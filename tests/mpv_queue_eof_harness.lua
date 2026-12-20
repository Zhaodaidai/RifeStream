-- Headless regression for keep-open EOF, duplicate events and user stop.
local real=require 'mp'
local utils=require 'mp.utils'
local events,observers,messages,timers={},{},{},{}
local props={['time-pos']=1,duration=1,pause=true,seeking=false}
local nexts=0
local fake={register_script_message=function(n,f)messages[n]=f end,add_key_binding=function()end,add_hook=function()end,
register_event=function(n,f)events[n]=f end,observe_property=function(n,_,f)observers[n]=f end,
add_periodic_timer=function()return{kill=function()end,resume=function()end}end,
add_timeout=function(_,f)local t={fn=f};function t:kill()self.killed=true end;timers[#timers+1]=t;return t end,
enable_messages=function()end,get_property_number=function(n,d)return props[n] or d end,get_property_bool=function(n,d)if props[n]==nil then return d else return props[n]end end,
get_property_native=function(n)return props[n]end,set_property_native=function(n,v)props[n]=v end,set_property_bool=function(n,v)props[n]=v end,
set_property=function(n,v)props[n]=v end,msg={error=function()end,warn=function()end},
commandv=function(...)local a={...};if a[1]=='script-message' and a[2]=='rife_queue_next' then nexts=nexts+1 end end}
local function drain()local q=timers;timers={};for _,t in ipairs(q)do if not t.killed then t.fn()end end end
package.loaded.mp=fake
local ok,err=pcall(function()
 dofile(real.get_opt('source'))
 local function check_subs(tracks, expected)
  props.sid, props['secondary-sid'], props['track-list'] = 1, 7, tracks
  events['file-loaded']()
  assert(props.sid==expected and props['secondary-sid']==7, 'subtitle preference failed: '..tostring(props.sid))
  props.sid=false; events['playback-restart'](); assert(props.sid==false, 'manual subtitle off must persist')
 end
 check_subs({{type='sub',id=1,title='繁體中文'}, {type='sub',id=2,title='简日'},
     {type='sub',id=3,title='简体中文'}, {type='sub',id=4,title='简英'}}, 3)
 check_subs({{type='sub',id=1,lang='chi'}, {type='sub',id=2,title='簡英雙語'},
     {type='sub',id=7,title='简体中文'}}, 2)
 check_subs({{type='sub',id=1,lang='zh-TW'}, {type='sub',id=2,lang='zh-Hans'}}, 2)
 check_subs({{type='sub',id=1,lang='eng'}, {type='sub',id=2,['external-filename']='show.CHS.ass'}}, 2)
 check_subs({{type='sub',id=1,lang='eng'}, {type='audio',id=2,lang='zh-CN'}}, 1)
 print('SUBTITLE_PREFERENCE_VERIFIED')
 assert(observers['eof-reached'],'keep-open EOF observer is missing')
 events['playback-restart']()
 observers['eof-reached']('eof-reached',true);drain();assert(nexts==1,'EOF must advance')
 events['end-file']({reason='eof'});observers['eof-reached']('eof-reached',true);drain();assert(nexts==1,'EOF paths must not advance twice')
 events['playback-restart']();events['end-file']({reason='stop'});drain();assert(nexts==1,'manual stop must not advance')
 observers['eof-reached']('eof-reached',true);events.shutdown();drain();assert(nexts==1,'shutdown must cancel pending auto advance')
 print('QUEUE_EOF_VERIFIED keep_open=true next_once=true duplicate_event_ignored=true manual_stop_preserved=true shutdown_cancels=true')
end)
package.loaded.mp=real
if not ok then print('QUEUE_EOF_ERROR='..tostring(err))end
real.commandv('quit',ok and 0 or 1)
