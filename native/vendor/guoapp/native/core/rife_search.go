package core

import (
	"context"
	_ "embed"
	"errors"
	"strings"
)

//go:embed rife_hongguo.js
var rifeHongguoExports string

func (engine *nativeEngine) rifeSearch(ctx context.Context, input nativeInput) (nativeCatalogResult, error) {
	if input.Source != "hongguo" || strings.TrimSpace(input.Query) == "" || len([]rune(input.Query)) > 100 {
		return nativeCatalogResult{}, errors.New("红果搜索参数无效")
	}
	provider, ok := engine.downloader.provider("hongguo")
	if !ok {
		return nativeCatalogResult{}, errors.New("红果源不可用")
	}
	module, ok := provider.(*jsProvider)
	if !ok {
		return nativeCatalogResult{}, errors.New("红果运行时不支持")
	}
	var page jsDramaPage
	if err := module.call(ctx, "rifeSearch", &page, max(1, input.Page), input.Query); err != nil {
		return nativeCatalogResult{}, err
	}
	result := nativeCatalogResult{Items: []LibraryDrama{}, Page: max(1, input.Page), HasMore: page.HasMore, Warning: page.Warning}
	for _, drama := range page.Items {
		result.Items = append(result.Items, NativeNormalize(drama))
	}
	return result, nil
}
func (engine *nativeEngine) rifeScore(ctx context.Context, input nativeInput) (any, error) {
	if !strings.HasPrefix(input.Drama.ID, "hongguo:") || input.Drama.Title == "" {
		return nil, errors.New("评分作品无效")
	}
	provider, ok := engine.downloader.provider("hongguo")
	if !ok {
		return nil, errors.New("红果源不可用")
	}
	module, ok := provider.(*jsProvider)
	if !ok {
		return nil, errors.New("红果运行时不支持")
	}
	var score string
	err := module.call(ctx, "rifeScore", &score, input.Drama.ID, input.Drama.Title)
	return map[string]string{"score": score}, err
}
