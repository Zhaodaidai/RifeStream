const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const test = require('node:test');

class Element {
  constructor(tag = '') {
    this.tagName = tag;
    this.children = [];
    this.events = new Map();
    this.attributes = {};
    this.value = '';
    this.textContent = '';
  }
  addEventListener(event, fn) { this.events.set(event, fn); }
  emit(event) { return this.events.get(event)?.({ preventDefault() {} }); }
  replaceChildren(...nodes) { this.children = nodes; }
  append(...nodes) { this.children.push(...nodes); }
  setAttribute(name, value) { this.attributes[name] = value; }
  removeAttribute(name) { delete this.attributes[name]; }
  focus() {}
  close() { this.open = false; this.emit('close'); }
  showModal() { this.open = true; }
}

function harness() {
  const elements = new Map([...fs.readFileSync('web/index.html', 'utf8').matchAll(/id="([^"]+)"/g)]
    .map(([, id]) => [id, new Element()]));
  const calls = [];
  const context = {
    document: { getElementById: id => {
      assert.ok(elements.has(id), 'real HTML element: ' + id);
      return elements.get(id);
    }, createElement: tag => new Element(tag) },
    URL, URLSearchParams, renderState() {},
    api(path, options) {
      return new Promise((resolve, reject) => calls.push({ path, options, resolve, reject }));
    },
  };
  vm.runInNewContext(fs.readFileSync('web/online.js', 'utf8'), context);
  return { get: id => elements.get(id), calls };
}

test('cover navigation, 50-episode ranges, cross-range selection and one ordered batch', async () => {
  const { get, calls } = harness();
  get('onlineProvider').value = 'youku';
  get('onlineQuery').value = '作品';
  const pending = get('onlineSearchForm').emit('submit');
  const rows = Array.from({ length: 125 }, (_, i) => ({
    label: '第 ' + (i + 1) + ' 集', url: 'https://v.youku.com/v_show/id_X' + (i + 1) + '.html',
  }));
  calls[0].resolve({ results: [{ id: 'work', title: '作品', cover: 'https://image.test/cover', episodes: rows }] });
  await pending;
  assert.equal(get('onlineResult').children.length, 1);
  const card = get('onlineResult').children[0];
  assert.equal(card.children[0].children[0].src, 'https://image.test/cover');
  await card.emit('click');
  assert.equal(get('onlineResult').hidden, true);
  assert.deepEqual(get('onlineRanges').children.map(node => node.textContent), ['1–50', '51–100', '101–125']);
  assert.equal(get('onlineEpisode').children.length, 50);
  let checkbox = get('onlineEpisode').children[0].children[0];
  checkbox.checked = true;
  checkbox.emit('change');
  get('onlineRanges').children[2].emit('click');
  assert.equal(get('onlineEpisode').children.length, 25);
  get('onlineSelectGroup').emit('click');
  assert.equal(get('onlineAdd').textContent, '加入列表（26）');
  get('onlineRanges').children[0].emit('click');
  assert.equal(get('onlineEpisode').children[0].children[0].checked, true);
  get('onlineRanges').children[2].emit('click');
  get('onlineSelectGroup').emit('click');
  assert.equal(get('onlineAdd').textContent, '加入列表');
  get('onlineSelectGroup').emit('click');
  const saving = get('onlineAdd').emit('click');
  assert.equal(calls.length, 2, 'batch does not resolve every media item');
  const body = JSON.parse(calls[1].options.body);
  assert.equal(body.items.length, 26);
  assert.equal(body.items[0].title, '作品 · 第 1 集');
  assert.equal(body.items[1].title, '作品 · 第 101 集');
  assert.equal(body.items[25].title, '作品 · 第 125 集');
  assert.equal(body.play, false);
  calls[1].resolve({});
  await saving;
});

test('changing query discards a stale episode response and requested episode opens its range', async () => {
  const { get, calls } = harness();
  get('onlineProvider').value = 'mgtv';
  get('onlineQuery').value = '作品';
  const searching = get('onlineSearchForm').emit('submit');
  calls[0].resolve({ results: [{ id: '123', title: '旧作品' }] });
  await searching;
  const loading = get('onlineResult').children[0].emit('click');
  get('onlineQuery').value = '新作品 102集';
  get('onlineQuery').emit('input');
  const newSearch = get('onlineSearchForm').emit('submit');
  calls[2].resolve({ results: [{ id: '456', title: '新作品', episodes:
    Array.from({ length: 125 }, (_, i) => ({ label: '第 ' + (i + 1) + ' 集', url: 'https://www.mgtv.com/b/1/' + (i + 1) + '.html' })) }] });
  await newSearch;
  await get('onlineResult').children[0].emit('click');
  calls[1].resolve({ episodes: [{ label: '旧集', url: 'https://www.mgtv.com/b/1/1.html' }] });
  await loading;
  assert.equal(get('onlineWorkTitle').textContent, '新作品');
  assert.equal(get('onlineRanges').children[2].attributes['aria-pressed'], true);
  assert.equal(get('onlineEpisode').children[1].children[0].checked, true);
  assert.equal(get('onlineOfficial').href, 'https://www.mgtv.com/b/1/102.html');
});
