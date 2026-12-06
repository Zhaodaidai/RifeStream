const fs=require('fs'),vm=require('vm'),assert=require('node:assert/strict');
const source=fs.readFileSync('web/app.js','utf8');
function take(a,b){const i=source.indexOf(a);assert(i>=0);return source.slice(i,source.indexOf(b,i));}
const inputs={localTargetFps:{value:'100'},mobileTargetFps:{value:'60'},scale1080p:{checked:true}};
const ctx={document:{getElementById:id=>inputs[id],activeElement:null},introSeconds:{value:'0',getAttribute:()=>null},skipIntro:{checked:false},formatTime:String,parseTimeSeconds:Number};
vm.createContext(ctx);vm.runInContext(take('function paintSettings(settings)', '\nasync function saveSettings'),ctx);
ctx.paintSettings({local_target_fps:130,mobile_target_fps:70});assert.equal(inputs.localTargetFps.value,130);assert.equal(inputs.mobileTargetFps.value,70);
inputs.localTargetFps.value='100';inputs.mobileTargetFps.value='60';const p=ctx.settingsPayload();assert.equal(p.local_target_fps,100);assert.equal(p.mobile_target_fps,60);
ctx.document.activeElement=inputs.localTargetFps;ctx.paintSettings({local_target_fps:130,mobile_target_fps:70});assert.equal(inputs.localTargetFps.value,'100');assert.equal(inputs.mobileTargetFps.value,70);
console.log('PASS: independent FPS defaults, payload and focused-input preservation');
