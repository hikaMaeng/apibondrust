package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/hex"
	"encoding/pem"
	"errors"
	"flag"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"time"
)

const gateway = "192.168.0.128:18181"

// 18.conf pins the GF target, API location, request headers and ACL policy.
// A change requires review before opting back into the direct path.
const hostPolicy = "d28537d11fc2ceb956224c13cd44374fb7294dd2cd00ee7e4ab298d2d6664596"
const npm = "127.0.0.1:18444"

type monitor struct {
	config, certs, keyfile, lease string
	key                           [32]byte
	active                        atomic.Pointer[tls.Certificate]
	ready                         atomic.Bool
	npmConfig                     *tls.Config
}

func readKey(file string) ([32]byte, error) {
	data, err := os.ReadFile(file)
	data = bytes.Trim(data, " \t\n\r\v\f")
	if err != nil || len(data) < 32 {
		return [32]byte{}, errors.New("invalid ingress key")
	}
	return sha256.Sum256(data), nil
}

func checkPolicy(file string) error {
	data, err := os.ReadFile(file)
	got := sha256.Sum256(data)
	if err != nil || hex.EncodeToString(got[:]) != hostPolicy {
		return errors.New("NPM host policy changed or unreadable")
	}
	return nil
}

// Windows cannot always follow Certbot's Linux symlinks. Select exactly the
// leaf offered by NPM with verified hostname and trust chain, never the newest
// file by name. The private key stays in its original Certbot archive.
func archivePair(dir string, leaf []byte) (*tls.Certificate, error) {
	files, err := filepath.Glob(filepath.Join(dir, "fullchain*.pem"))
	if err != nil {
		return nil, errors.New("unreadable certificate archive")
	}
	for _, file := range files {
		data, err := os.ReadFile(file)
		if err != nil {
			continue
		}
		block, _ := pem.Decode(data)
		if block == nil || !bytes.Equal(block.Bytes, leaf) {
			continue
		}
		key := filepath.Join(dir, "privkey"+strings.TrimPrefix(filepath.Base(file), "fullchain"))
		secret, err := os.ReadFile(key)
		if err != nil {
			continue
		}
		pair, err := tls.X509KeyPair(data, secret)
		if err == nil {
			return &pair, nil
		}
	}
	return nil, errors.New("no matching certificate pair")
}

func (m *monitor) refresh() error {
	if err := checkPolicy(m.config); err != nil {
		return err
	}
	if now, err := readKey(m.keyfile); err != nil || m.key != now {
		return errors.New("ingress key changed or unreadable")
	}
	// NPM accepts a PROXY v2 LOCAL command with no identity for a TLS-only probe.
	preface := append(bytes.Clone(proxyMagic), 0x20, 0, 0, 0)
	c, err := npmTLS(context.Background(), npm, preface, m.npmConfig)
	if err != nil {
		return errors.New("NPM certificate validation failed")
	}
	leaf := c.(*tls.Conn).ConnectionState().PeerCertificates[0].Raw
	c.Close()
	if current := m.active.Load(); current == nil || !bytes.Equal(current.Certificate[0], leaf) {
		pair, err := archivePair(m.certs, leaf)
		if err != nil {
			return err
		}
		m.active.Store(pair)
	}
	gf, err := net.DialTimeout("tcp", gateway, 2*time.Second)
	if err != nil {
		return errors.New("gateway unavailable")
	}
	gf.Close()
	return nil
}

func (m *monitor) watch() {
	for {
		err := m.refresh()
		if err == nil {
			err = os.WriteFile(m.lease, []byte("ready"), 0600)
		}
		if err != nil {
			m.ready.Store(false)
			_ = os.Remove(m.lease)
		} else {
			m.ready.Store(true)
		}
		time.Sleep(15 * time.Second)
	}
}

func (m *monitor) certificate(hello *tls.ClientHelloInfo) (*tls.Certificate, error) {
	if !strings.EqualFold(hello.ServerName, domain) || m.active.Load() == nil {
		return nil, errors.New("unrecognized SNI")
	}
	return m.active.Load(), nil
}

func main() {
	repo := flag.String("repo", ".", "APIBond checkout")
	listen := flag.String("listen", "127.0.0.1:18445", "IPv4 loopback listener")
	config := flag.String("config", "F:/desktop/docker/infra1/ngx/data/nginx/proxy_host/18.conf", "NPM policy")
	certs := flag.String("certs", "F:/desktop/docker/infra1/ngx/letsencrypt/archive/npm-28", "Certbot archive")
	check := flag.Bool("check", false, "validate dependencies and exit without serving")
	flag.Parse()
	if host, _, err := net.SplitHostPort(*listen); err != nil || host != "127.0.0.1" {
		log.Fatal("loopback required")
	}
	root := filepath.Join(*repo, "work/live")
	m := &monitor{
		config: *config, certs: *certs,
		keyfile:   filepath.Join(root, ".apibond/ingress.key"),
		lease:     filepath.Join(root, "central-https/ready"),
		npmConfig: &tls.Config{ServerName: domain, MinVersion: tls.VersionTLS12, NextProtos: []string{"http/1.1"}},
	}
	var err error
	m.key, err = readKey(m.keyfile)
	if err != nil {
		log.Fatal(err)
	}
	if err = m.refresh(); err != nil {
		log.Fatal(err)
	}
	if *check {
		return
	}
	ln, err := net.Listen("tcp4", *listen)
	if err != nil {
		log.Fatal("cannot bind loopback listener")
	}
	server := &http.Server{
		ConnContext:       associate,
		Handler:           handlers(gateway, npm, &m.ready, m.npmConfig),
		TLSConfig:         &tls.Config{GetCertificate: m.certificate, MinVersion: tls.VersionTLS12},
		ReadHeaderTimeout: 15 * time.Second, IdleTimeout: 75 * time.Second,
		ErrorLog: log.New(io.Discard, "", 0),
	}
	go m.watch()
	err = server.ServeTLS(signedListener{ln, m.key}, "", "")
	_ = os.Remove(m.lease)
	if err != nil {
		log.Fatal("native HTTPS server stopped")
	}
}
