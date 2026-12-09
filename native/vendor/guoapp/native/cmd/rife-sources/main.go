package main

import (
	"bufio"
	"crypto/rand"
	"duanjuapp/native/core"
	_ "embed"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"
)

//go:embed login.html
var loginPage string

func main() {

	if len(os.Args) == 2 && os.Args[1] == "--contract" {
		fmt.Println(`{"sources":["hongguo","sorani"],"account":"sorani","transport":"loopback-http","legacy_transport":"stdio","foreground_slots":3,"background_slots":1,"hongguo_fast_search":true,"next_episode_preload":true,"login":"loopback-slider"}`)
		return
	}
	if len(os.Args) != 2 {
		fmt.Fprintln(os.Stderr, "usage: rife-sources DATA_DIRECTORY")
		os.Exit(2)
	}
	data, err := filepath.Abs(os.Args[1])
	if err != nil {
		panic(err)
	}
	init, _ := json.Marshal(map[string]any{"action": "initialize", "directory": data, "cache": filepath.Join(data, "cache")})
	var ready struct {
		OK    bool   `json:"ok"`
		Error string `json:"error"`
	}
	if json.Unmarshal([]byte(core.NativeRequest(string(init))), &ready) != nil || !ready.OK {
		fmt.Fprintln(os.Stderr, ready.Error)
		os.Exit(1)
	}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		panic(err)
	}
	nonce := make([]byte, 32)
	if _, err = rand.Read(nonce); err != nil {
		panic(err)
	}
	route := "/" + hex.EncodeToString(nonce)
	origin := "http://" + listener.Addr().String()
	mux := http.NewServeMux()
	mux.Handle(route+"/request", requestHandler(listener.Addr().String(), core.NativeRequest))
	mux.HandleFunc(route+"/", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("X-Frame-Options", "DENY")
		w.Header().Set("Referrer-Policy", "no-referrer")
		if r.Host != listener.Addr().String() {
			http.Error(w, "invalid host", 403)
			return
		}
		if r.URL.Path == route+"/" && r.Method == "GET" {
			w.Header().Set("Content-Type", "text/html; charset=utf-8")
			io.WriteString(w, loginPage)
			return
		}
		if r.URL.Path != route+"/account" || r.Method != "POST" || r.Header.Get("Origin") != origin {
			http.NotFound(w, r)
			return
		}
		var input struct {
			Command string          `json:"command"`
			Account json.RawMessage `json:"account"`
		}
		if json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&input) != nil {
			http.Error(w, "invalid input", 400)
			return
		}
		switch input.Command {
		case "", "captcha", "login", "logout":
		default:
			http.Error(w, "invalid command", 400)
			return
		}
		raw, _ := json.Marshal(map[string]any{"action": "sourceAccount", "source": "sorani", "command": input.Command, "account": input.Account})
		w.Header().Set("Content-Type", "application/json")
		io.WriteString(w, core.NativeRequest(string(raw)))
	})
	go (&http.Server{Handler: mux, ReadHeaderTimeout: 5 * time.Second}).Serve(listener)
	handshake, _ := json.Marshal(map[string]string{"login_url": origin + route + "/", "request_url": origin + route + "/request"})
	fmt.Println(string(handshake))
	scanner := bufio.NewScanner(os.Stdin)
	scanner.Buffer(make([]byte, 65536), 4<<20)
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" {
			continue
		}
		var input map[string]any
		if json.Unmarshal([]byte(line), &input) != nil {
			fmt.Println(`{"ok":false,"error":"invalid JSON"}`)
			continue
		}
		action, _ := input["action"].(string)
		switch action {
		case "catalog", "detail", "resolve", "sourceAccount", "categories", "release", "seasons", "sourceDanmaku", "recommendations", "rifeSearch", "rifeScore", "preload", "cancelRead":
			fmt.Println(core.NativeRequest(line))
		default:
			fmt.Println(`{"ok":false,"error":"unsupported action"}`)
		}
	}
}

func requestHandler(host string, invoke func(string) string) http.Handler {
	foreground := make(chan struct{}, 3)
	background := make(chan struct{}, 1)
	var playbackSequence uint64
	var resolveMu sync.Mutex
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("Content-Type", "application/json")
		if r.Host != host || r.Method != "POST" || r.Header.Get("Origin") != "" {
			http.Error(w, "invalid request", 403)
			return
		}
		var input map[string]any
		if json.NewDecoder(http.MaxBytesReader(w, r.Body, 4<<20)).Decode(&input) != nil {
			http.Error(w, "invalid JSON", 400)
			return
		}
		action, _ := input["action"].(string)
		switch action {
		case "catalog", "detail", "resolve", "sourceAccount", "categories", "release", "seasons", "sourceDanmaku", "recommendations", "rifeSearch", "rifeScore", "preload", "cancelRead":
		default:
			http.Error(w, "unsupported action", 400)
			return
		}
		slots := foreground
		if bg, _ := input["background"].(bool); bg || action == "preload" {
			slots = background
		}
		select {
		case slots <- struct{}{}:
			defer func() { <-slots }()
		case <-r.Context().Done():
			return
		}
		if action == "resolve" {
			resolveMu.Lock()
			defer resolveMu.Unlock()
			playbackSequence++
			input["sequence"] = playbackSequence
		}
		raw, _ := json.Marshal(input)
		io.WriteString(w, invoke(string(raw)))
	})

}
