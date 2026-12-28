package main

import (
	"context"
	"crypto/tls"
	"io"
	"log"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"path"
	"strings"
	"sync/atomic"
	"time"
)

const domain = "apibond.neurondev.net"

type clientKey struct{}

func associate(ctx context.Context, c net.Conn) context.Context {
	sc := c.(*tls.Conn).NetConn().(*signedConn)
	return context.WithValue(ctx, clientKey{}, &sc.client)
}

func npmTLS(ctx context.Context, address string, header []byte, config *tls.Config) (net.Conn, error) {
	c, err := (&net.Dialer{Timeout: 4 * time.Second}).DialContext(ctx, "tcp", address)
	if err != nil {
		return nil, err
	}
	_ = c.SetDeadline(time.Now().Add(8 * time.Second))
	if _, err = c.Write(header); err != nil {
		c.Close()
		return nil, err
	}
	conn := tls.Client(c, config)
	if err = conn.HandshakeContext(ctx); err != nil {
		c.Close()
		return nil, err
	}
	_ = c.SetDeadline(time.Time{})
	return conn, nil
}

func route(target url.URL, transport http.RoundTripper, direct bool) *httputil.ReverseProxy {
	return &httputil.ReverseProxy{
		Transport:     transport,
		FlushInterval: -1,
		ErrorLog:      log.New(io.Discard, "", 0),
		ErrorHandler: func(w http.ResponseWriter, _ *http.Request, _ error) {
			// Never replay a POST after any part might have reached the gateway.
			http.Error(w, "upstream unavailable", http.StatusBadGateway)
		},
		Rewrite: func(p *httputil.ProxyRequest) {
			id := p.In.Context().Value(clientKey{}).(*clientIdentity)
			p.Out.URL.Scheme = target.Scheme
			p.Out.URL.Host = target.Host
			p.Out.Host = domain
			h := p.Out.Header
			for _, name := range []string{"X-Apibond-Peer", "X-Apibond-Lan-Proof", "X-Apibond-Domain", "X-Real-IP", "X-Forwarded-Scheme"} {
				h.Del(name)
			}
			if direct {
				h.Del("Cookie")
				h.Set("X-Apibond-Domain", "1")
				h.Set("X-Apibond-Peer", id.peer)
				h.Set("X-Apibond-Lan-Proof", id.proof)
				h.Set("X-Forwarded-Proto", "https")
				h.Set("X-Forwarded-Scheme", "https")
				h.Set("X-Forwarded-For", id.peer)
				h.Set("X-Real-Ip", id.peer)
			}
			// Incoming trailer names/values must not override the signed headers.
			p.Out.Trailer = nil
		},
	}
}

func handlers(gateway, npm string, ready *atomic.Bool, npmConfig *tls.Config) http.Handler {
	api := route(url.URL{Scheme: "http", Host: gateway}, &http.Transport{
		DialContext:        (&net.Dialer{Timeout: 5 * time.Second, KeepAlive: 30 * time.Second}).DialContext,
		DisableCompression: true, MaxIdleConnsPerHost: 64, IdleConnTimeout: 60 * time.Second,
		ResponseHeaderTimeout: time.Hour,
	}, true)
	// The PROXY v2 header authenticates a TCP connection, not an HTTP request.
	// Never share an NPM connection across peers, including HTTP/2 clients.
	fallback := route(url.URL{Scheme: "https", Host: npm}, &http.Transport{
		DisableCompression: true, DisableKeepAlives: true,
		DialTLSContext: func(ctx context.Context, _, addr string) (net.Conn, error) {
			id := ctx.Value(clientKey{}).(*clientIdentity)
			return npmTLS(ctx, addr, id.wire, npmConfig)
		},
	}, false)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		id, _ := r.Context().Value(clientKey{}).(*clientIdentity)
		host := strings.ToLower(strings.TrimSuffix(r.Host, ":443"))
		if id == nil || len(id.wire) == 0 || host != domain || r.URL.IsAbs() || r.Method == "CONNECT" || r.Header.Get("Upgrade") != "" {
			http.Error(w, "misdirected request", http.StatusMisdirectedRequest)
			return
		}
		// ReverseProxy removes fields named by Connection. Do not let it
		// strip NPM's origin checks or the client's credentials.
		for _, field := range r.Header.Values("Connection") {
			for token := range strings.SplitSeq(field, ",") {
				switch strings.ToLower(strings.TrimSpace(token)) {
				case "origin", "sec-fetch-site", "authorization", "cookie", "x-api-key":
					http.Error(w, "invalid connection header", http.StatusBadRequest)
					return
				}
			}
		}
		if ready.Load() && strings.HasPrefix(r.URL.EscapedPath(), "/v1/") && strings.HasPrefix(path.Clean(r.URL.Path)+"/", "/v1/") && !strings.Contains(r.URL.Path, "\\") {
			api.ServeHTTP(w, r)
			return
		}
		fallback.ServeHTTP(w, r)
	})
}
