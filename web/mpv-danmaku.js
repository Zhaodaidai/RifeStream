/* Settings for the native MPV overlay; no browser video or media timer. */
class MpvDanmakuSettings {
  constructor({api, renderState, showError}) {
    Object.assign(this, {api, renderState, showError});
    this.fields = Object.fromEntries(Object.entries({
      enabled: 'Enabled', opacity: 'Opacity', fontSize: 'FontSize',
      area: 'Area', speed: 'Speed', delay: 'Delay',
    }).map(([key, suffix]) => [key, document.getElementById(`nativeDanmaku${suffix}`)]));
    this.status = document.getElementById('nativeDanmakuStatus');
    this.reload = document.getElementById('reloadDanmakuBtn');
    this.pending = false;
    this.migrated = false;
    for (const field of Object.values(this.fields)) field.addEventListener('change', () => this.save());
    this.reload.addEventListener('click', () => this.save({reload: true}));
  }

  payload() {
    return Object.fromEntries(Object.entries(this.fields).map(([key, field]) =>
      [key, key === 'enabled' ? field.checked : Number(field.value)]));
  }

  async save(extra = {}) {
    if (this.pending) return;
    for (const field of Object.values(this.fields)) {
      if (field.reportValidity && !field.reportValidity()) return;
    }
    this.pending = true;
    this.busy(true);
    try {
      const payload = {...this.payload(), ...extra};
      const state = await this.api('/api/danmaku/settings', {method: 'POST', body: JSON.stringify(payload)});
      try { window.localStorage.setItem('rife.danmaku', JSON.stringify(state.danmaku_settings)); } catch {}
      this.pending = false;
      this.renderState(state);
      this.status.textContent = state.streaming ? '弹幕设置已保存，正在同步到 MPV…' : '弹幕设置已保存，下次播放时加载';
    } catch (error) {
      this.showError(error.message);
      this.status.textContent = '弹幕设置保存失败，请重试';
    } finally {
      this.pending = false;
      this.busy(false);
    }
  }

  busy(value) {
    for (const field of Object.values(this.fields)) field.disabled = value;
    this.reload.disabled = value;
  }

  paint(state) {
    if (this.pending) return;
    const settings = state.danmaku_settings || {};
    // Move the existing browser preferences once; another browser cannot replace
    // settings already configured on the server.
    if (!this.migrated) {
      this.migrated = true;
      if (!state.danmaku_configured) {
        try {
          const saved = JSON.parse(window.localStorage.getItem('rife.danmaku') || 'null');
          if (saved && typeof saved === 'object') {
            Promise.resolve().then(() => this.save({...saved, only_if_unconfigured: true}));
          }
        } catch {}
      }
    }
    for (const [key, field] of Object.entries(this.fields)) {
      if (document.activeElement === field) continue;
      if (key === 'enabled') field.checked = settings[key] !== false;
      else if (settings[key] !== undefined) {
        // Old browsers allowed every opacity value, including e.g. 80%.
        if (key === 'opacity' && ![...field.options].some(o => Number(o.value) === settings[key])) {
          const option = document.createElement('option');
          option.value = String(settings[key]); option.textContent = `${settings[key]}%`;
          field.appendChild(option);
        }
        field.value = String(settings[key]);
      }
    }
    const native = state.danmaku;
    this.status.textContent = !settings.enabled ? '弹幕已关闭' : native
      ? `${native.enabled === false ? 'MPV 已临时隐藏 · ' : ''}${native.message || '等待弹幕'}${native.source ? ` · ${native.source}` : ''}${native.renderer === 'libass-secondary' && native.fps > 0 ? ` · 原生 ASS / 跟随视频 ${Math.round(native.fps)} FPS` : ''}`
      : (state.streaming ? '等待 MPV 弹幕状态…' : '播放时自动匹配弹幕');
  }
}
