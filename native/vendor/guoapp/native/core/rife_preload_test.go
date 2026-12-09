package core

import (
	"bytes"
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"
)

func TestRifePreloadCachedPrefixIsReusedAndReleased(t *testing.T) {
	var count atomic.Int32
	data := bytes.Repeat([]byte("prebuffer-test"), 8192)
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		count.Add(1)
		w.Header().Set("ETag", `"v1"`)
		http.ServeContent(w, r, "video.mp4", time.Unix(1700000000, 0), bytes.NewReader(data))
	}))
	defer upstream.Close()
	engine := &nativeEngine{downloader: &Downloader{client: upstream.Client()}}
	plan, err := engine.nativeOpenPlayback(context.Background(), nativePlaybackChoices(ProviderMedia{URL: upstream.URL + "/video.mp4"}, 0))
	if err != nil {
		t.Fatal(err)
	}
	defer engine.stream.server.Close()
	token := engine.playbacks[plan.Session].streamSession
	warmed := engine.stream.nativePrefetch(context.Background(), token, plan.URL, 0)
	if warmed != int64(len(data)) || count.Load() != 1 {
		t.Fatalf("warm bytes=%d count=%d", warmed, count.Load())
	}
	for i := 0; i < 2; i++ {
		req, _ := http.NewRequest("GET", plan.URL, nil)
		req.Header.Set("Range", "bytes=0-4095")
		response, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		body, err := io.ReadAll(response.Body)
		response.Body.Close()
		if err != nil || response.StatusCode != 206 || !bytes.Equal(body, data[:4096]) {
			t.Fatalf("cached prefix status=%d bytes=%d error=%v", response.StatusCode, len(body), err)
		}
	}
	if count.Load() != 1 {
		t.Fatalf("cache ignored: upstream count=%d", count.Load())
	}
	engine.nativeReleasePlayback(plan.Session)
	response, err := http.Get(plan.URL)
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if response.StatusCode < 400 {
		t.Fatal("released stream still accessible")
	}
	t.Logf("PRELOAD_CACHE bytes=%d upstream_fetches=1 cached_prefix_reads=2 released_status=%d", warmed, response.StatusCode)
}
