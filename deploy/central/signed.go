package main

import (
	"bytes"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"errors"
	"io"
	"net"
	"net/netip"
	"sync"
)

// Only the exact header emitted by https-ingress.py is accepted. Keep the
// original bytes so fallback to NPM preserves the signed peer and its ports.
var proxyMagic = []byte("\r\n\r\n\x00\r\nQUIT\n")
var invalidProxy = errors.New("invalid ingress preface")

type clientIdentity struct {
	wire  []byte
	peer  string
	proof string
}

func readIdentity(r io.Reader, key [32]byte) (clientIdentity, error) {
	var h [16]byte
	if _, err := io.ReadFull(r, h[:]); err != nil {
		return clientIdentity{}, err
	}
	if !bytes.Equal(h[:12], proxyMagic) || h[12] != 0x21 {
		return clientIdentity{}, invalidProxy
	}
	var n int
	switch h[13] {
	case 0x11:
		n = 4
	case 0x21:
		n = 16
	default:
		return clientIdentity{}, invalidProxy
	}
	size := 2*n + 4 + 3 + 64
	if int(binary.BigEndian.Uint16(h[14:])) != size {
		return clientIdentity{}, invalidProxy
	}
	body := make([]byte, size)
	if _, err := io.ReadFull(r, body); err != nil {
		return clientIdentity{}, err
	}
	tlv := body[2*n+4:]
	if !bytes.Equal(tlv[:3], []byte{0xe0, 0, 64}) {
		return clientIdentity{}, invalidProxy
	}
	mac := hmac.New(sha256.New, key[:])
	mac.Write(body[:n])
	digest := hex.AppendEncode(nil, mac.Sum(nil))
	if !hmac.Equal(digest, tlv[3:]) {
		return clientIdentity{}, invalidProxy
	}
	ip, _ := netip.AddrFromSlice(body[:n])
	return clientIdentity{wire: append(h[:], body...), peer: ip.String(), proof: string(digest)}, nil
}

// Lazy parsing keeps a slow client off the accept loop. ServeTLS installs
// the handshake deadline before the first read on this connection.
type signedListener struct {
	net.Listener
	key [32]byte
}
type signedConn struct {
	net.Conn
	key    [32]byte
	init   sync.Once
	client clientIdentity
	err    error
}

func (l signedListener) Accept() (net.Conn, error) {
	c, err := l.Listener.Accept()
	if err != nil {
		return nil, err
	}
	return &signedConn{Conn: c, key: l.key}, nil
}
func (s *signedConn) Read(p []byte) (int, error) {
	s.init.Do(func() { s.client, s.err = readIdentity(s.Conn, s.key) })
	if s.err != nil {
		return 0, s.err
	}
	return s.Conn.Read(p)
}
