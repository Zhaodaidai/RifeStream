const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const events = {}, rangeEvents = {}, instances = [], seeks = [], timers = new Map();
let timerId = 0, plays = 0, failSeek = false, resolveSeek, ends = 0, starts = 0;
const navigations = [];
const document = {activeElement:null,body:{},createElement(){return {ownerDocument:this,dataset:{},events:{},setAttribute(n,v){this[n]=v;},removeAttribute(n){delete this[n];},addEventListener(n,f){this.events[n]=f;},focus(){document.activeElement=this;}};}};
const video = {
  ownerDocument: document,
  currentTime: 0, seekable: {length: 0}, pauses: 0, ended: false,
  addEventListener: (n, fn) => { events[n] = fn; },
  pause() { this.pauses++; events.pause?.(); }, load() { this.currentTime = 0; },
  removeAttribute() {}, play() { plays++; return Promise.reject(new Error('blocked')); },
};
const timeline = {addEventListener(n, f) {rangeEvents[n] = f;}, setAttribute(n,v) {this[n]=v;}, style:{setProperty(){}}};
const progress = {setAttribute(n,v){this[n]=v;}, removeAttribute(n){delete this[n];}};
const clock = {}, hint = {}, uiInstances = [];
class Hls {
  static Events = {ERROR:'error', MANIFEST_PARSED:'manifest'};
  static isSupported() { return true; }
  constructor(config) {this.config=config; this.events={};instances.push(this);}
  on(n,f){this.events[n]=f;} loadSource(url){this.url=url;} attachMedia(){} destroy(){this.destroyed=true;}
}
class Plyr {
  constructor(media,config){
    this.events={};this.fullscreen={active:false};this.media=media;this.config=config;
    const play=document.createElement('button'),volume={};
    const children=[play,volume];
    Object.defineProperty(play,'nextSibling',{get:()=>children[children.indexOf(play)+1]});
    this.elements={buttons:{play:[play]},container:{classList:{toggle(n,v){this[n]=v;}},style:{setProperty(n,v){this[n]=v;},removeProperty(n){delete this[n];}}},controls:{children,
      querySelector:s=>s==='.plyr__volume'?volume:play,
      insertBefore:(node,before)=>{children.splice(children.indexOf(before),0,node);if(node===progress)this.progress=node;}}};
    uiInstances.push(this);
  }
  on(n,fn){this.events[n]=fn;}
}
const context = {window:{Plyr,Hls,location:{href:'http://localhost:10000',hostname:'localhost'}}, URL,
  setTimeout(fn, delay){const id=++timerId;timers.set(id,{fn,delay});return id;},clearTimeout(id){timers.delete(id);}};
vm.createContext(context);
vm.runInContext(fs.readFileSync('web/player.js','utf8')+'\nthis.Player=EmbeddedPlayer;',context);
let player;
player = new context.Player({video,progress,timeline,clock,hint,formatTime:String,onNavigate:offset=>navigations.push(offset),onPlayRequest:()=>starts++,onEnded:()=>ends++, seek:async seconds=>{
  seeks.push(seconds);
  if(failSeek)throw new Error('seek failure');
  if(resolveSeek === null)await new Promise(resolve=>{resolveSeek=resolve;});
  player.update({...player.state,start:seconds,playback_id:player.state.playback_id+1,hls_ready:false,streaming:true});
}});
const base={current:{id:'ep1',title:'one'},hls_ready:true,playback_id:10,start:0,duration:1200,seekable:true,hls_url:'http://192.168.1.8:8888/rife/index.m3u8'};
const flush = async()=>{await Promise.resolve();await Promise.resolve();};
(async()=>{
  assert.equal(uiInstances.length,1);assert.equal(player.ui.progress,progress);
  assert.equal(player.ui.config.iconUrl,'/vendor/plyr.svg');assert.equal(player.ui.config.keyboard.global,false);
  assert.equal(player.ui.config.controls.includes('progress'),false);assert.equal(player.ui.config.settings.join(','),'speed');
  assert.match(player.ui.config.blankVideo,/^data:video\/mp4;base64,/);
  player.update(base);const first=player.hls;
  assert.match(first.url,/^http:\/\/localhost:8888/);assert.equal(first.config.startPosition,0);
  player.update({...base,position:400});assert.equal(player.hls,first,'poll does not reload');
  video.currentTime=12;events.timeupdate();assert.equal(clock.textContent,'12 / 1200');
  events.loadedmetadata();await flush();assert.match(hint.textContent,/播放按钮/);
  const before=plays;first.events.manifest();assert.equal(plays,before,'one autoplay attempt per load');
  video.play=()=>{plays++;return Promise.resolve();};events.playing();events.pause();
  assert.equal(player.wantsPlayback,false);
  video.seekable={length:1,start:()=>0,end:()=>30};await player.jump(15);
  assert.equal(video.currentTime,15);assert.equal(plays,before,'local seek preserves pause');
  await player.jump(900);assert.deepEqual(seeks,[900]);assert.equal(first.destroyed,true);
  assert.equal(player.hls,null);assert.equal(clock.textContent,'900 / 1200');
  player.update({...player.state,hls_ready:true});events.loadedmetadata();
  assert.equal(plays,before,'server seek preserves pause');
  const stale=player.hls;player.update({...base,current:{id:'ep2'},playback_id:20});
  assert.equal(player.wantsPlayback,true);assert.equal(stale.destroyed,true);
  stale.events.error(null,{fatal:true});assert.equal(player.retry,null,'old HLS cannot retry new session');
  stale.events.manifest();assert.equal(plays,before,'old manifest cannot autoplay');
  events.loadedmetadata();await flush();assert.equal(plays,before+1);
  video.currentTime=23;player.hls.events.error(null,{fatal:true});
  const retry=player.retry;assert.equal(timers.get(retry).delay,1000);timers.get(retry).fn();timers.delete(retry);
  assert.equal(player.hls.config.startPosition,23,'retry resumes same fragment position');
  assert.equal(player.retry,null);
  player.hls.events.error(null,{fatal:true});player.update({...base,hls_ready:false,streaming:true});
  assert.equal(timers.size,0,'switch cancels retries');assert.match(hint.textContent,/等待/);
  player.update({...base,streaming:false});assert.ok(player.hls,'completed encode remains playable');
  player.update({...base,current:null,hls_ready:false,streaming:false});assert.equal(player.key,null);
  player.update({...base,start:300,playback_id:100});video.currentTime=8;
  timeline.value=700;rangeEvents.input();player.paint();assert.equal(clock.textContent,'700 / 1200');
  rangeEvents.pointercancel();assert.equal(clock.textContent,'308 / 1200');
  let stopped=false;rangeEvents.keydown({stopPropagation(){stopped=true;}});assert.ok(stopped);
  video.seekable={length:0};resolveSeek=null;const pending=player.jump(900);
  assert.equal(timeline.disabled,true);assert.equal(clock.textContent,'900 / 1200');
  player.update({...player.state});assert.equal(clock.textContent,'900 / 1200');
  resolveSeek();await pending;resolveSeek=undefined;assert.equal(timeline.disabled,false);assert.equal(progress['aria-busy'],undefined);
  player.update({...player.state,hls_ready:true});video.currentTime=8;failSeek=true;
  await assert.rejects(player.jump(1000),/seek failure/);assert.equal(timeline.disabled,false);
  assert.equal(player.hls.config.startPosition,8,'failed seek resumes old session position');failSeek=false;
  events.loadedmetadata();events.ended();assert.equal(ends,1);player.suspend(false);events.ended();assert.equal(ends,1,'no ended transition after stop');
  player.update({...base,playback_id:150});let rejectSeek;
  const savedSeek=player.seek;player.seek=()=>new Promise((_,reject)=>{rejectSeek=reject;});
  const staleSeek=player.jump(900);player.suspend(false);const loads=instances.length;
  rejectSeek(new Error('cancelled session'));await assert.rejects(staleSeek,/cancelled session/);
  assert.equal(player.key,null);assert.equal(instances.length,loads,'late seek failure must not revive stopped media');player.seek=savedSeek;
  // An asynchronous autoplay rejection from the previous load must not replace new-session feedback.
  player.update({...base,playback_id:200});let rejectPlay;video.play=()=>new Promise((_,reject)=>{rejectPlay=reject;});
  player.wantsPlayback=true;player.autoplay();player.update({...base,playback_id:201});hint.textContent='new session';rejectPlay(new Error('old rejection'));await flush();assert.equal(hint.textContent,'new session');
  player.update({...base,seekable:false,duration:0});assert.equal(timeline.disabled,true);
  assert.equal(uiInstances.length,1);
  // Desktop frame follows source ratio and viewport space, not a fixed tall flex slot.
  const main={computed:{paddingTop:'24px',paddingBottom:'24px'},ownerDocument:{querySelector:()=>({getBoundingClientRect:()=>({height:81})})}};
  const viewer={clientWidth:1002,computed:{paddingLeft:'20px',paddingRight:'20px',paddingBottom:'18px',borderTopWidth:'1px',borderBottomWidth:'1px'},closest:()=>main,querySelector:s=>({getBoundingClientRect:()=>({height:s==='.viewer-head'?48:72})})};
  const frame={parentElement:viewer,computed:{borderLeftWidth:'1px',borderRightWidth:'1px',borderTopWidth:'1px',borderBottomWidth:'1px'},style:{setProperty(n,v){this[n]=v;},removeProperty(n){delete this[n];}}};
  context.window.getComputedStyle=e=>e.computed;context.window.innerHeight=900;
  context.window.matchMedia=()=>({matches:true});player.frame=frame;
  video.videoWidth=1920;video.videoHeight=1080;player.fitFrame();
  assert.equal(frame.style['--frame-width'],'962px');assert.equal(frame.style['--frame-height'],'542px');
  video.videoWidth=3840;video.videoHeight=2160;player.fitFrame();
  assert.equal(frame.style['--frame-width'],'962px');assert.equal(frame.style['--frame-height'],'542px','4K and 1080p have the same display ratio');
  context.window.innerHeight=500;player.fitFrame();
  assert.equal(parseFloat(frame.style['--frame-height']),231);
  assert.ok(Math.abs((parseFloat(frame.style['--frame-width'])-2)/(parseFloat(frame.style['--frame-height'])-2)-16/9)<1e-6);
  video.videoWidth=1920;video.videoHeight=800;player.fitFrame();
  assert.ok(Math.abs((parseFloat(frame.style['--frame-width'])-2)/(parseFloat(frame.style['--frame-height'])-2)-2.4)<1e-6,'use actual media ratio, never crop');
  context.window.matchMedia=()=>({matches:false});player.fitFrame();
  assert.equal(frame.style['--frame-width'],undefined);assert.equal(frame.style['--frame-height'],undefined,'mobile returns to unmodified CSS');
  // Fullscreen uses native landscape when allowed and rotates all web controls otherwise.
  assert.equal(player.ui.config.fullscreen.container,'.video-stage');
  assert.equal(player.ui.config.fullscreen.iosNative,false);
  context.window.innerWidth=390;context.window.innerHeight=844;
  context.window.matchMedia=()=>({matches:true});player.ui.fullscreen.active=true;
  let locks=0,unlocks=0;
  const orientation={lock:async value=>{assert.equal(value,'landscape');locks++;throw new Error('not supported');},unlock:()=>unlocks++};
  context.window.screen={orientation};
  await player.enterLandscapeFullscreen();
  const surface=player.ui.elements.container;
  assert.equal(locks,1);assert.equal(surface.classList['plyr--landscape-fallback'],true);
  assert.equal(surface.style['--landscape-width'],'844px');assert.equal(surface.style['--landscape-height'],'390px');
  context.window.innerWidth=844;context.window.innerHeight=390;player.syncFullscreenLayout();
  assert.equal(surface.classList['plyr--landscape-fallback'],false,'physical landscape must not rotate twice');
  player.ui.fullscreen.active=false;player.exitLandscapeFullscreen();assert.equal(unlocks,1);
  assert.equal(surface.style['--landscape-width'],undefined);
  context.window.innerWidth=390;context.window.innerHeight=844;player.ui.fullscreen.active=true;
  delete context.window.screen.orientation;await player.enterLandscapeFullscreen();
  assert.equal(surface.classList['plyr--landscape-fallback'],true,'missing API still gets landscape controls');
  player.exitLandscapeFullscreen();
  context.window.screen.orientation={lock:async value=>{assert.equal(value,'landscape');locks++;},unlock:()=>unlocks++};
  await player.enterLandscapeFullscreen();assert.equal(surface.classList['plyr--landscape-fallback'],true);
  player.exitLandscapeFullscreen();
  let resolveLock;context.window.screen.orientation={lock:()=>new Promise(r=>{resolveLock=r;}),unlock:()=>unlocks++};
  const lateLock=player.enterLandscapeFullscreen();player.ui.fullscreen.active=false;player.exitLandscapeFullscreen();
  resolveLock();await lateLock;assert.equal(unlocks,4,'unlock a delayed native lock after exit');
  assert.equal(surface.classList['plyr--landscape-fallback'],false);
  context.window.matchMedia=()=>({matches:false});await player.enterLandscapeFullscreen();
  assert.equal(player.mobileFullscreen,false,'desktop never locks or rotates');
  // Neighbour buttons flank only the control-bar Play button, never the large overlay.
  const controls=player.ui.elements.controls,playButton=player.ui.elements.buttons.play[0];
  assert.equal(controls.children.indexOf(player.previousButton)+1,controls.children.indexOf(playButton));
  assert.equal(controls.children.indexOf(playButton)+1,controls.children.indexOf(player.nextButton));
  player.update({...base,has_prev:false,has_next:true});
  assert.equal(player.previousButton.hidden,true);assert.equal(player.nextButton.hidden,false);
  player.previousButton.events.click();assert.deepEqual(navigations,[]);
  player.nextButton.events.click();assert.deepEqual(navigations,[1]);
  player.setActionState(true);player.nextButton.events.click();
  assert.deepEqual(navigations,[1]);assert.equal(playButton.disabled,true);assert.equal(player.nextButton['aria-busy'],'true');
  player.update({...base,has_prev:true,has_next:true});assert.equal(player.previousButton.disabled,true,'poll does not clear pending switch');
  player.setActionState(false);assert.equal(playButton.disabled,false);assert.equal(player.nextButton['aria-busy'],undefined);
  player.previousButton.events.click();assert.deepEqual(navigations,[1,-1]);
  document.activeElement=player.nextButton;player.update({...base,has_prev:true,has_next:false});
  assert.equal(player.previousButton.hidden,false);assert.equal(player.nextButton.hidden,true);
  assert.equal(document.activeElement,playButton,'boundary removal restores keyboard focus');
  player.update({...base,has_prev:true,has_next:true});document.activeElement=player.nextButton;
  player.nextButton.events.click();player.setActionState(true);document.activeElement=document.body;
  player.update({...base,has_prev:true,has_next:false});player.setActionState(false);
  assert.equal(document.activeElement,playButton,'disabled pending button losing focus still restores at list boundary');
  assert.equal(player.ui.config.listeners.play(),true,'loaded Play/Pause stays local');assert.equal(starts,0);
  player.update({...base,hls_ready:false,streaming:false,has_prev:false,has_next:false});
  assert.equal(player.ui.config.listeners.play(),false);assert.equal(starts,1,'idle Play starts server transcode');
  player.setActionState(true);player.ui.config.listeners.play();assert.equal(starts,1,'pending click cannot start twice');
  player.setActionState(false);player.update({...base,hls_ready:false,streaming:true});
  player.ui.config.listeners.play();assert.equal(starts,1,'waiting for HLS cannot restart transcode');
  player.update({...base,current:null,hls_ready:false,has_prev:false,has_next:false});
  assert.equal(player.previousButton.hidden,true);assert.equal(player.nextButton.hidden,true);assert.equal(playButton.disabled,true);
  assert.equal(player.ui.config.listeners.play(),false);assert.equal(starts,1);
  // A UUID changes media identity even when all old clock-based fields collide.
  const identified={...base,session_id:'session-a'};
  player.update(identified);const sessionA=player.hls;
  assert.equal(new URL(sessionA.url).searchParams.get('session'),'session-a');
  player.update({...identified,position:400});assert.equal(player.hls,sessionA,'same UUID poll does not reload');
  player.update({...identified,session_id:'session-b'});
  assert.equal(sessionA.destroyed,true,'new UUID invalidates old media at equal playback_id/start');
  assert.notEqual(player.hls,sessionA);
  assert.equal(new URL(player.hls.url).searchParams.get('session'),'session-b');
  const sessionB=player.hls;sessionA.events.error(null,{fatal:true});
  assert.equal(player.hls,sessionB,'old UUID callbacks cannot mutate successor');
  player.update({...identified,session_id:'local-mpv',output:'mpv',streaming:true});
  assert.equal(sessionB.destroyed,true);
  assert.equal(player.hls,null,'MPV output never loads HLS, even if stale readiness is true');
  assert.match(hint.textContent,/MPV/);
  console.log('PASS: local MPV mode detaches browser HLS playback');
  console.log('PASS: UUID media keys and cache identity distinguish equal clocks; old callbacks isolated');
  console.log('PASS: previous/play/next order, first/middle/last/single/empty visibility, offsets, pending isolation, focus recovery, idle start/local pause');
  console.log('PASS: mobile landscape lock/rejection/missing API, portrait fallback, physical rotation, exit/late-lock cleanup, desktop isolation');
  console.log('PASS: desktop1080p/4K/source ratio/short viewport fitting and mobile CSS restoration');
  console.log('PASS: Plyr reuse/local icons/full-episode timeline; polling no reload; start/switch/stop/finished encode');
  console.log('PASS: local/server seek preserves pause; failed seek restores session; retry resumes position; stale HLS/play promises ignored');
  console.log('PASS: autoplay once per load, retry cancellation/backoff, drag/keyboard/pending seek/disabled/busy/ended isolation');
})().catch(error=>{console.error(error);process.exitCode=1;});
