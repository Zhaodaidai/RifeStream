-- Run with bundled mpv --no-config --idle=yes --script=this-file --script-opts=source=.../rife_queue.lua,expect=fixed
local real_mp=require 'mp'
local utils=require 'mp.utils'
local events, observers, periodic, timeouts, hooks={}, {}, {}, {}, {}
local props={['time-pos']=790,duration=1369,seeking=false,pause=false}
local loads,nexts=0,0
local options
local command={revision=1,session='test-session',root='fixture',directory='fixture/session',progress='history',start=780,length=0,media={video='https://example.test/video.mkv',audio='https://example.test/audio?a=1,2&b=x',headers={'Authorization: fixture','Origin: one,two'},http_proxy='http://proxy.test'},item={id='same-item',title='fixture'}}
local env=os.getenv
local open=io.open
os.getenv=function(n) if n=='RIFE_LOCAL_CONTROL' then return 'control' elseif n=='RIFE_NATIVE_SESSION' then return 'test-session' end return nil end
io.open=function(p,m) if p=='control' then return {read=function()return utils.format_json(command)end,close=function()end}end return open(p,m)end
local fake={
 enable_messages=function()end, register_event=function(n,f)events[n]=f end,observe_property=function(n,_,f)observers[n]=f end,
 register_script_message=function()end,add_key_binding=function()end,add_hook=function(n,_,f)hooks[n]=f end,
 add_periodic_timer=function(_,f)periodic[#periodic+1]=f;return {kill=function()end,resume=function()end}end,
 add_timeout=function(_,f)local t={fn=f,killed=false};function t:kill()self.killed=true end;timeouts[#timeouts+1]=t;return t end,
 get_property_number=function(n,default)return props[n] or default end,get_property_bool=function(n,d)if props[n]==nil then return d end return props[n]end,
 set_property_bool=function(n,v)props[n]=v end,get_property_native=function(n)return props[n]end,set_property_native=function(n,v)props[n]=v;return true end,get_property=function(n)return props[n]end,
 set_property=function(n,v)props[n]=v end,msg={error=function()end,warn=function()end,info=function()end},
 commandv=function(...)
 local a={...};if a[1]=='loadfile' then loads=loads+1;options=a[5];hooks.on_load();return true elseif a[1]=='script-message' and a[2]=='rife_queue_next' then nexts=nexts+1 end
 end}
package.loaded.mp=fake
local function drain()local q=timeouts;timeouts={};for _,t in ipairs(q)do if not t.killed then t.fn()end end end
local ok,err=pcall(function()
 dofile(real_mp.get_opt('source'))
 if events['start-file'] then events['start-file']()end
 if events['playback-restart'] then events['playback-restart']()end
 props['time-pos']=361;props.seeking=true
 if events.seek then events.seek()end
 if observers['time-pos'] then observers['time-pos']('time-pos',361)end
 if events['log-message'] then events['log-message']({prefix='ffmpeg',text='[ffmpeg] Seek failed (to 291288907, size 382)'})end
 props['time-pos']=1369;props.seeking=false
 events['end-file']({reason='eof'})
 drain();drain()
 print('UNCACHED_SEEK='..utils.format_json({reloads=loads,next_episode=nexts,options=options,recovery=props['user-data/rife-seek-recovery']or false}))
 if real_mp.get_opt('expect')=='fixed' then
 assert(loads==1 and nexts==0,'failed range seek must reload the same file instead of advancing')
 assert(options:find('start=361',1,true),'retry must preserve requested backward seek position')
 local headers=props['file-local-options/http-header-fields']
 assert(headers[1]=='Authorization: fixture' and headers[2]=='Origin: one,two','retry must retain HTTP headers')
 assert(props['file-local-options/audio-files'][1]==command.media.audio,'preserve audio URL as a single track')
 if events['start-file'] then events['start-file']()end
 props.pause=true -- keep-open sets pause at the false EOF. Recovery must resume.
 if events['file-loaded'] then events['file-loaded']()end
 assert(props.pause==false,'reopen must undo the false EOF pause')
 props['time-pos']=361.5
 if events['playback-restart'] then events['playback-restart']()end
 assert(not props['user-data/rife-seek-recovery'],'successful restart clears recovery')
 props['time-pos']=1369
 events['end-file']({reason='eof'});drain();drain()
 assert(nexts==1,'genuine EOF must still advance once')
 print('GENUINE_EOF=next_episode_once')
 -- Repeat transport failures: stop after the bounded number of reopens.
 props['time-pos']=250;props.seeking=true;events.seek()
 for _=1,6 do
  events['log-message']({text='Seek failed (to 123, size 0)'})
  events['end-file']({reason='eof'});drain();drain()
 end
 assert(loads==4 and nexts==1,'recovery retries must be bounded and never advance')
 print('PERSISTENT_FAILURE=bounded_three_reloads_no_advance')
 -- An explicit new controller load cancels recovery belonging to the old file.
 props['time-pos']=111;props.seeking=true
 command.revision=2;command.session='new-session';command.media.audio=nil;command.media.headers={}
 periodic[1]()
 assert(#props['file-local-options/audio-files']==0 and #props['file-local-options/http-header-fields']==0,'clear old audio and headers')
 assert(not props['user-data/rife-seek-recovery'],'new episode cancels old recovery')
 if events.shutdown then events.shutdown()end
 drain();drain()
 print('NEW_EPISODE=cancels_old_recovery')
 end
end)
package.loaded.mp=real_mp;io.open=open;os.getenv=env
if not ok then print('SEEK_PROBE_ERROR='..tostring(err))end
real_mp.commandv('quit',ok and 0 or 1)
