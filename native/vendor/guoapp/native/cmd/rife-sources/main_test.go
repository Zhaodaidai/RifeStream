package main

import (
	"encoding/json"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func TestForegroundDoesNotWaitForBackgroundAndRejectsBrowserOrigin(t *testing.T) {
	slowStarted := make(chan struct{})
	finishSlow := make(chan struct{})
	handler := requestHandler("fixture", func(raw string) string {
		var input map[string]any
		json.Unmarshal([]byte(raw), &input)
		if input["background"] == true {
			close(slowStarted)
			<-finishSlow
		}
		return `{"ok":true,"data":{"done":true}}`
	})
	slowDone := make(chan struct{})
	go func() {
		r := httptest.NewRequest("POST", "http://fixture/request", strings.NewReader(`{"action":"rifeScore","background":true}`))
		handler.ServeHTTP(httptest.NewRecorder(), r)
		close(slowDone)
	}()
	<-slowStarted
	t0 := time.Now()
	request := httptest.NewRequest("POST", "http://fixture/request", strings.NewReader(`{"action":"detail"}`))
	w := httptest.NewRecorder()
	handler.ServeHTTP(w, request)
	if w.Code != 200 || time.Since(t0) > 100*time.Millisecond {
		t.Fatalf("foreground waited: %s %d", time.Since(t0), w.Code)
	}
	select {
	case <-slowDone:
		t.Fatal("background must still be blocked")
	default:
	}
	close(finishSlow)
	<-slowDone
	for _, origin := range []string{"https://evil.test", "http://fixture"} {
		r := httptest.NewRequest("POST", "http://fixture/request", strings.NewReader(`{"action":"detail"}`))
		r.Header.Set("Origin", origin)
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		if w.Code != 403 {
			t.Fatal("browser-origin accepted")
		}
	}
	t.Log("TRANSPORT foreground_finished_while_background_blocked=true origin_guard=true")
}
func TestResolveSequencesAreAssignedMonotonically(t *testing.T) {
	var previous float64
	handler := requestHandler("fixture", func(raw string) string {
		var v map[string]any
		json.Unmarshal([]byte(raw), &v)
		if v["sequence"].(float64) <= previous {
			t.Error("nonmonotonic sequence")
		}
		previous = v["sequence"].(float64)
		return `{"ok":true}`
	})
	for i := 0; i < 3; i++ {
		r := httptest.NewRequest("POST", "http://fixture/request", strings.NewReader(`{"action":"resolve","sequence":99}`))
		handler.ServeHTTP(httptest.NewRecorder(), r)
	}
	if previous != 3 {
		t.Fatal(previous)
	}
}

func TestPreloadUsesBackgroundLaneAndCancelReadBypassesIt(t *testing.T) {
	entered := make(chan struct{})
	finish := make(chan struct{})
	cancelled := make(chan struct{})
	handler := requestHandler("fixture", func(raw string) string {
		var v map[string]any
		json.Unmarshal([]byte(raw), &v)
		switch v["action"] {
		case "preload":
			close(entered)
			<-finish
		case "cancelRead":
			close(cancelled)
		}
		return `{"ok":true}`
	})
	done := make(chan struct{})
	go func() {
		r := httptest.NewRequest("POST", "http://fixture/request", strings.NewReader(`{"action":"preload"}`))
		handler.ServeHTTP(httptest.NewRecorder(), r)
		close(done)
	}()
	<-entered
	r := httptest.NewRequest("POST", "http://fixture/request", strings.NewReader(`{"action":"cancelRead"}`))
	handler.ServeHTTP(httptest.NewRecorder(), r)
	<-cancelled
	select {
	case <-done:
		t.Fatal("preload unexpectedly finished")
	default:
	}
	close(finish)
	<-done
	t.Log("PRELOAD_TRANSPORT auto_background=true cancel_read_does_not_wait_for_prefetch=true")
}
