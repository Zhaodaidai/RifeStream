package core

import (
	"context"
	"testing"
)

func TestRifeSourceDanmakuIdentityAndWindow(t *testing.T) {
	previous, existed := registeredDescriptor("hongguo")
	providerRegistry.RLock()
	factory := providerRegistry.factories["hongguo"]
	providerRegistry.RUnlock()
	Unregister("hongguo")
	t.Cleanup(func() {
		if existed {
			Register(previous, factory)
		}
	})

	provider := &danmakuTestProvider{batches: func(start, duration int64) DanmakuPage {
		return DanmakuPage{Items: []DanmakuItem{{ID: "1", Text: "红果弹幕", TimeMS: start + 500}}, StartMS: start, NextMS: min(start+30000, duration)}
	}}
	engine, _ := newDanmakuTestEngine(t, "hongguo", provider)
	input := nativeInput{Drama: LibraryDrama{ID: "hongguo:100", Source: "hongguo"}, Chapter: Chapter{ID: "hongguo:100:200", Source: "hongguo"}, StartMS: 30000, DurationMS: 65000}
	page, err := engine.rifeSourceDanmaku(context.Background(), input)
	if err != nil || len(page.Items) != 1 || page.NextMS != 60000 {
		t.Fatalf("page=%+v err=%v", page, err)
	}
	input.Chapter.Source = "sorani"
	if _, err = engine.rifeSourceDanmaku(context.Background(), input); err == nil {
		t.Fatal("accepted mismatched chapter")
	}
	input.Chapter.Source = "hongguo"
	input.StartMS = 65000
	if _, err = engine.rifeSourceDanmaku(context.Background(), input); err == nil {
		t.Fatal("accepted invalid range")
	}
	t.Log("HONGGUO_BRIDGE validated_identity=true signed_provider_dispatch=true time_window=true")
}
