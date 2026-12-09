package core

import (
	"context"
	"errors"
)

// Fetch a signed source window from the immutable chapter identity. The Rust host
// owns the playback session and publishes one document to both native renderers.
func (engine *nativeEngine) rifeSourceDanmaku(ctx context.Context, input nativeInput) (DanmakuPage, error) {
	source, _, valid := SplitProviderDramaID(input.Drama.ID)
	if !valid || source != "hongguo" || !nativeChapterAvailable(input.Drama, input.Chapter) || input.StartMS < 0 || input.DurationMS <= input.StartMS || input.DurationMS > DanmakuMaxDurationMS {
		return DanmakuPage{}, errors.New("红果弹幕参数无效")
	}
	p, ok := engine.downloader.provider(source)
	if !ok {
		return DanmakuPage{}, errors.New("红果源不可用")
	}
	provider, ok := providerAs[DanmakuProvider](p)
	if !ok {
		return DanmakuPage{}, errors.New("红果源不支持弹幕")
	}
	series, video, ok := provider.DanmakuIDs(Task{DramaID: input.Drama.ID, Chapter: input.Chapter, Index: input.Index})
	if !ok {
		return DanmakuPage{}, errors.New("红果分集弹幕标识无效")
	}
	return provider.Danmaku(ctx, series, video, input.StartMS, input.DurationMS)
}
