const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
function fixture(saved=null) {
  const fields={}, calls=[], errors=[], renders=[];
  const local={value:saved};
  const document={activeElement:null,createElement(){return {};},getElementById(id){
    if (id === 'nativeDanmakuDelay') return null;
    return fields[id] ||= {value:'',checked:false,options:[25,50,75,100].map(value=>({value:String(value)})),
      addEventListener(name,fn){this[name]=fn;},reportValidity(){return true;},appendChild(option){this.options.push(option);}};
  }};
  const context={document,window:{localStorage:{getItem(){return local.value;},setItem(key,value){local.value=value;}}}};
  vm.createContext(context);
  vm.runInContext(fs.readFileSync('web/mpv-danmaku.js','utf8')+'\nthis.Settings=MpvDanmakuSettings;',context);
  let finish,fail;
  const ui=new context.Settings({api(path,options){calls.push({path,body:JSON.parse(options.body)});return new Promise((resolve,reject)=>{finish=resolve;fail=reject;});},renderState(s){renders.push(s);ui.paint(s);},showError(e){errors.push(e);}});
  return {ui,fields,calls,errors,renders,document,local,resolve:s=>finish(s),reject:e=>fail(e)};
}
const state={danmaku_configured:true,danmaku_settings:{enabled:true,opacity:80,fontSize:24,area:50,speed:1,delay:0},
 streaming:true,danmaku:{renderer:'libass-secondary',fps:95.903,count:20000,source:'自带弹幕',message:'已加载 20000 条弹幕'}};
(async()=>{
 const f=fixture();f.ui.paint(state);
 assert.equal(f.fields.nativeDanmakuOpacity.value,'80');
 assert.equal(f.fields.nativeDanmakuOpacity.options.length,5);
 assert.match(f.fields.nativeDanmakuStatus.textContent,/96 FPS/);
 f.document.activeElement=f.fields.nativeDanmakuFontSize;
 f.fields.nativeDanmakuFontSize.value='27';f.ui.paint(state);
 assert.equal(f.fields.nativeDanmakuFontSize.value,'27');
 const pending=f.ui.save();f.ui.save();assert.equal(f.calls.length,1);
 assert.equal(f.calls[0].path,'/api/danmaku/settings');
 assert.equal(f.calls[0].body.fontSize,27);
 assert.equal('delay' in f.calls[0].body,false);
 assert.equal(f.fields.nativeDanmakuEnabled.disabled,true);
 f.resolve(state);await pending;assert.equal(f.renders.length,1);
 assert.equal(f.fields.nativeDanmakuEnabled.disabled,false);
 const rejected=f.ui.save();f.reject(new Error('disk full'));await rejected;
 assert.equal(f.errors[0],'disk full');assert.equal(f.ui.pending,false);
 const legacy=fixture(JSON.stringify({enabled:false,opacity:75,fontSize:24,area:25,speed:1.5}));
 legacy.ui.paint({...state,danmaku_configured:false});await Promise.resolve();
 assert.equal(legacy.calls.length,1);assert.equal(legacy.calls[0].body.only_if_unconfigured,true);
 assert.equal(legacy.calls[0].body.enabled,false);
 legacy.resolve(state);await Promise.resolve();
 const configured=fixture(JSON.stringify({enabled:false}));configured.ui.paint(state);await Promise.resolve();
 assert.equal(configured.calls.length,0,'configured server preferences cannot be replaced by stale browser storage');
 console.log('PASS: native MPV live settings, subtitle FPS status, focused edits, failure recovery, duplicate guard and one-time legacy migration');
})().catch(e=>{console.error(e);process.exitCode=1;});
