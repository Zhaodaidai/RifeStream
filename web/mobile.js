(() => {
  const panel = document.getElementById('mobilePlayback');
  const status = document.getElementById('mobileStatus');
  globalThis.mobilePlayback = {paint(state) {
    const mobile = state.active_output === 'mobile';
    const selected = (state.settings?.output || 'mpv') === 'mobile';
    panel.hidden = !(mobile || selected);
    document.getElementById('outputBadge').textContent = state.streaming ? (mobile ? '手机播放' : '本地 MPV') : selected ? '手机播放' : '本地 MPV';
    const ready = mobile && Boolean(state.mobile_url);
    status.textContent = ready ? '已就绪，rife APP 自动接入播放' : state.streaming && mobile ? '正在准备手机音视频流，APP 将自动接入…' : '选择手机播放后，在 rife APP 中连接服务端';
    if (mobile || selected) document.getElementById('playerHint').textContent = status.textContent;
  }};
})();
