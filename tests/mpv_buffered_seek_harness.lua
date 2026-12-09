local real_mp=require 'mp'
local utils=require 'mp.utils'
local props={['time-pos']=10,['playback-time']=10,pause=false,seeking=false,['paused-for-cache']=false}
local events,observers,timers={}, {}, {}
local status,history
local open,rename,remove,getenv=io.open,os.rename,os.remove,os.getenv
os.getenv=function(n)
 if n=='RIFE_NATIVE_STATUS' then return 'probe-status' end
 if n=='RIFE_NATIVE_SESSION' then return 'probe-session' end
 if n=='RIFE_PROGRESS' then return 'probe-history' end
 if n=='RIFE_PROGRESS_METADATA' then return '{}' end
 return nil
end
io.open=function(path,mode)
 if path=='probe-status.tmp' or path=='probe-history.tmp' then
  return {write=function(self,text) if path=='probe-status.tmp' then status=utils.parse_json(text) else history=utils.parse_json(text) end;return self end,close=function()return true end}
 end
 return open(path,mode)
end
os.rename=function()return true end;os.remove=function()return true end
package.loaded['mp']={enable_messages=function()end,
 register_event=function(n,fn)events[n]=fn end,register_script_message=function()end,
 observe_property=function(n,_,fn)observers[n]=fn end,
 add_periodic_timer=function(_,fn)timers[#timers+1]=fn;return {kill=function()end,resume=function()end}end,
 get_property_number=function(n) if n=='duration' then return 900 end;return props[n] end,
 get_property_bool=function(n,default)if props[n]==nil then return default end;return props[n]end,
 get_property=function()return 'nvdec'end,get_property_native=function()end,commandv=function()end}
local ok,err=pcall(function()
 dofile(real_mp.get_opt('source'))
 events['file-loaded']();events['playback-restart']();timers[1]()
 props.seeking=true;props['paused-for-cache']=true;props['time-pos']=600
 if events.seek then events.seek()end
 if observers.seeking then observers.seeking('seeking',true)end
 timers[1]()
 print('BUFFER_SEEK='..utils.format_json({position=status.position,history=history.position,seeking=status.seeking or false,buffering=status.buffering or false}))
 props.seeking=false;props['time-pos']=0;props['playback-time']=0
 if observers.seeking then observers.seeking('seeking',false)end
 timers[1]()
 assert(status.position==10 and history.position==10,'unconfirmed seek must retain last presented progress')
 print('BUFFER_TRANSIENT='..utils.format_json({position=status.position,history=history.position}))
 props['time-pos']=601;props['playback-time']=601;props['paused-for-cache']=false
 events['playback-restart']();timers[1]()
 assert(status.position==601 and history.position==601,'restart must commit the presented clock')
 print('SEEK_RESTART='..utils.format_json({position=status.position,history=history.position}))
 props.seeking=true;props['paused-for-cache']=true;props['time-pos']=800
 if events.seek then events.seek()end
 timers[1]();events.shutdown()
 assert(history.position==601,'shutdown must not persist an unconfirmed seek target')
 print('STOP_DURING_SEEK='..utils.format_json({history=history.position}))
end)
package.loaded['mp']=real_mp;io.open=open;os.rename=rename;os.remove=remove;os.getenv=getenv
if not ok then print('PROBE_ERROR='..tostring(err))end
real_mp.commandv('quit',ok and 0 or 1)
