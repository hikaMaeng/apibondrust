package main

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/binary"
	"encoding/hex"
	"encoding/pem"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"testing/iotest"
	"time"
)

var testKey = sha256.Sum256([]byte("fixture"))

func preface(peer string) []byte {
	ip := netip.MustParseAddr(peer).AsSlice()
	proto := byte(0x11)
	if len(ip) == 16 {
		proto = 0x21
	}
	mac := hmac.New(sha256.New, testKey[:])
	mac.Write(ip)
	buf := append(bytes.Clone(proxyMagic), 0x21, proto)
	buf = binary.BigEndian.AppendUint16(buf, uint16(2*len(ip)+4+3+64))
	buf = append(buf, ip...)
	buf = append(buf, ip...)
	buf = append(buf, 0, 80, 1, 187, 0xe0, 0, 64)
	return hex.AppendEncode(buf, mac.Sum(nil))
}

func TestSignedIdentity(t *testing.T) {
	for _, ip := range []string{"192.0.2.15", "2001:db8::abc"} {
		good := preface(ip)
		id, err := readIdentity(iotest.OneByteReader(bytes.NewReader(good)), testKey)
		if err != nil || id.peer != ip || !bytes.Equal(good, id.wire) {
			t.Fatal("split preface")
		}
		for _, i := range []int{0, 12, 13, 15, 16, len(good) - 67, len(good) - 66, len(good) - 1} {
			bad := bytes.Clone(good)
			bad[i] ^= 1
			if _, err := readIdentity(bytes.NewReader(bad), testKey); err == nil {
				t.Errorf("invalid byte accepted at %d", i)
			}
		}
	}
}

func tlsEndpoint(t *testing.T, h http.Handler, h2 bool) (string, *tls.Config) {
	t.Helper()
	s := httptest.NewUnstartedServer(h)
	s.Listener = signedListener{s.Listener, testKey}
	s.Config.ConnContext = associate
	s.EnableHTTP2 = h2
	s.StartTLS()
	t.Cleanup(s.Close)
	pool := x509.NewCertPool()
	pool.AddCert(s.Certificate())
	cfg := &tls.Config{RootCAs: pool, ServerName: "example.com", NextProtos: []string{"http/1.1"}}
	if h2 {
		cfg.NextProtos = []string{"h2", "http/1.1"}
	}
	return s.Listener.Addr().String(), cfg
}

func signedClient(t *testing.T, ip, addr string, cfg *tls.Config) *http.Client {
	t.Helper()
	tr := &http.Transport{ForceAttemptHTTP2: true, DialTLSContext: func(ctx context.Context, _, _ string) (net.Conn, error) { return npmTLS(ctx, addr, preface(ip), cfg) }}
	t.Cleanup(tr.CloseIdleConnections)
	return &http.Client{Transport: tr, Timeout: 5 * time.Second}
}

func TestProxyIsolation(t *testing.T) {
	var ready atomic.Bool
	ready.Store(true)
	api := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		peer := r.Header.Get("X-Apibond-Peer")
		id, err := readIdentity(bytes.NewReader(preface("192.0.2.20")), testKey)
		if err != nil || peer != id.peer || r.Host != domain || r.Header.Get("X-Forwarded-For") != id.peer || r.Header.Get("X-Real-IP") != peer ||
			r.Header.Get("X-Apibond-Lan-Proof") != id.proof || r.Header.Get("X-Apibond-Domain") != "1" || r.Header.Get("Cookie") != "" ||
			r.Header.Get("X-Forwarded-Proto") != "https" || r.Header.Get("Authorization") != "Bearer test" || r.Header.Get("X-Api-Key") != "ok" || len(r.Header.Values("X-Apibond-Peer")) != 1 ||
			r.URL.RawQuery != "q=a%20b&k=1&k=2" || r.Method != "POST" {
			t.Error("invalid API forwarding")
		}
		io.WriteString(w, "api")
	}))
	defer api.Close()
	npm, cfg := tlsEndpoint(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		id := r.Context().Value(clientKey{}).(*clientIdentity)
		if r.Host != domain || r.Header.Get("Cookie") != "test=1" || r.Header.Get("X-Apibond-Peer") != "" || r.Header.Get("X-Apibond-Lan-Proof") != "" || r.Header.Get("X-Forwarded-For") != "" || r.Header.Get("Origin") != "https://"+domain {
			t.Error("invalid NPM forwarding")
		}
		io.WriteString(w, id.peer)
	}), false)
	addr, front := tlsEndpoint(t, handlers(api.Listener.Addr().String(), npm, &ready, cfg), true)
	first := signedClient(t, "192.0.2.20", addr, front)
	second := signedClient(t, "2001:db8::2", addr, front)
	call := func(c *http.Client, path, expect string) {
		t.Helper()
		req, _ := http.NewRequest("POST", "https://"+domain+path, strings.NewReader("{}"))
		for _, name := range []string{"X-Apibond-Peer", "X-Apibond-Domain", "X-Apibond-Lan-Proof", "X-Forwarded-For", "X-Forwarded-Proto", "X-Real-IP"} {
			req.Header.Add(name, "forged")
			req.Header.Add(name, "forged2")
		}
		req.Header.Set("Cookie", "test=1")
		req.Header.Set("Origin", "https://"+domain)
		req.Header.Set("Authorization", "Bearer test")
		req.Header.Set("X-Api-Key", "ok")
		resp, err := c.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		got, _ := io.ReadAll(resp.Body)
		resp.Body.Close()
		if resp.ProtoMajor != 2 || resp.StatusCode != 200 || string(got) != expect {
			t.Fatalf("%s returned %s %d %q", path, resp.Proto, resp.StatusCode, got)
		}
	}
	call(first, "/v1/search?q=a%20b&k=1&k=2", "api")
	call(first, "/admin/", "192.0.2.20")
	call(second, "/", "2001:db8::2")
	call(first, "/v1/%2e%2e/admin/", "192.0.2.20")
	ready.Store(false)
	call(second, "/v1/models", "2001:db8::2")
	req, _ := http.NewRequest("GET", "https://other.example/v1/models", nil)
	resp, err := first.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != 421 {
		t.Fatal("accepted wrong host")
	}
}

func TestConnectionCannotStripPolicy(t *testing.T) {
	addr, cfg := tlsEndpoint(t, handlers("", "", &atomic.Bool{}, nil), false)
	c := signedClient(t, "192.0.2.20", addr, cfg)
	for _, field := range []string{"oRiGiN", "Sec-Fetch-Site", "Authorization", "Cookie", "X-Api-Key"} {
		req, _ := http.NewRequest("POST", "https://"+domain+"/admin/api/native/path", nil)
		req.Header.Add("Connection", "keep-alive")
		req.Header.Add("Connection", "Te, "+field)
		req.Header.Set(field, "value")
		resp, err := c.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		if resp.StatusCode != 400 {
			t.Fatalf("accepted %s as a hop-by-hop header", field)
		}
	}
}

func TestNpmChunkedAndStatuses(t *testing.T) {
	var ready atomic.Bool
	ready.Store(true)
	npm, cfg := tlsEndpoint(t, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.ProtoMajor != 1 || r.ProtoMinor != 1 || r.TLS.ServerName != "example.com" {
			t.Error("bad NPM upstream protocol")
		}
		w.Header().Set("X-Frame-Options", "DENY")
		if r.Method == "GET" {
			w.Header().Set("Location", "https://"+domain+"/admin/?a=b")
			w.WriteHeader(308)
			return
		}
		if r.URL.RawQuery != "a=b" || len(r.TransferEncoding) != 1 || r.TransferEncoding[0] != "chunked" || r.Header.Get("Sec-Fetch-Site") != "cross-site" || r.Header.Get("Origin") != "https://external.invalid" {
			t.Error("request lost original admin metadata")
		}
		body, err := io.ReadAll(r.Body)
		if err != nil || string(body) != "one-two" {
			t.Error("streaming POST altered")
		}
		w.WriteHeader(403)
		w.(http.Flusher).Flush()
		io.WriteString(w, "denied")
	}), false)
	addr, front := tlsEndpoint(t, handlers("", npm, &ready, cfg), true)
	c := signedClient(t, "192.0.2.20", addr, front)
	c.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	resp, err := c.Get("https://" + domain + "/admin?a=b")
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != 308 || resp.Header.Get("Location") != "https://"+domain+"/admin/?a=b" {
		t.Fatal("redirect lost")
	}
	reader, writer := io.Pipe()
	go func() { defer writer.Close(); writer.Write([]byte("one-")); writer.Write([]byte("two")) }()
	req, _ := http.NewRequest("POST", "https://"+domain+"/admin/api/native/x?a=b", reader)
	req.Header.Set("Origin", "https://external.invalid")
	req.Header.Set("Sec-Fetch-Site", "cross-site")
	resp, err = c.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	data, err := io.ReadAll(resp.Body)
	resp.Body.Close()
	if err != nil || resp.ProtoMajor != 2 || resp.StatusCode != 403 || resp.Header.Get("X-Frame-Options") != "DENY" || string(data) != "denied" {
		t.Fatal("NPM response changed")
	}
}

func TestStreaming(t *testing.T) {
	var ready atomic.Bool
	ready.Store(true)
	seen := make(chan struct{})
	release := make(chan struct{})
	api := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		data := make([]byte, 1)
		if _, err := io.ReadFull(r.Body, data); err != nil {
			t.Error(err)
			return
		}
		close(seen)
		rest, _ := io.ReadAll(r.Body)
		if string(data)+string(rest) != "{\"model\":\"any\"}" {
			t.Error("request altered")
		}
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, "data: 1\n\n")
		w.(http.Flusher).Flush()
		<-release
		io.WriteString(w, "data: [DONE]\n\n")
	}))
	defer api.Close()
	addr, cfg := tlsEndpoint(t, handlers(api.Listener.Addr().String(), "", &ready, nil), true)
	c := signedClient(t, "192.0.2.10", addr, cfg)
	reader, writer := io.Pipe()
	go func() {
		writer.Write([]byte("{"))
		select {
		case <-seen:
		case <-time.After(2 * time.Second):
			t.Error("buffered request")
		}
		writer.Write([]byte("\"model\":\"any\"}"))
		writer.Close()
	}()
	resp, err := c.Post("https://"+domain+"/v1/chat/completions", "application/json", reader)
	if err != nil {
		close(release)
		t.Fatal(err)
	}
	defer resp.Body.Close()
	buf := make([]byte, 9)
	_, err = io.ReadFull(resp.Body, buf)
	close(release)
	if err != nil || string(buf) != "data: 1\n\n" {
		t.Fatal("first SSE chunk stalled")
	}
	rest, _ := io.ReadAll(resp.Body)
	if string(rest) != "data: [DONE]\n\n" {
		t.Fatal("missing stream end")
	}
}

func TestCertAndPolicy(t *testing.T) {
	s := httptest.NewTLSServer(http.NotFoundHandler())
	defer s.Close()
	temp := t.TempDir()
	leaf := s.Certificate().Raw
	key, err := x509.MarshalPKCS8PrivateKey(s.TLS.Certificates[0].PrivateKey)
	if err != nil {
		t.Fatal(err)
	}
	for name, data := range map[string]*pem.Block{"fullchain1.pem": {Type: "CERTIFICATE", Bytes: leaf}, "privkey1.pem": {Type: "PRIVATE KEY", Bytes: key}, "fullchain2.pem": {Type: "CERTIFICATE", Bytes: []byte{1}}} {
		if err = os.WriteFile(filepath.Join(temp, name), pem.EncodeToMemory(data), 0600); err != nil {
			t.Fatal(err)
		}
	}
	pair, err := archivePair(temp, leaf)
	if err != nil {
		t.Fatal(err)
	}
	m := &monitor{}
	m.active.Store(pair)
	if _, err = m.certificate(&tls.ClientHelloInfo{ServerName: "other.example"}); err == nil {
		t.Fatal("wrong SNI")
	}
	if _, err = m.certificate(&tls.ClientHelloInfo{ServerName: domain}); err != nil {
		t.Fatal("valid SNI")
	}
	if _, err = archivePair(temp, []byte{1}); err == nil {
		t.Fatal("unmatched cert accepted")
	}
	if checkPolicy(filepath.Join(temp, "fullchain1.pem")) == nil {
		t.Fatal("unexpected policy accepted")
	}
}
