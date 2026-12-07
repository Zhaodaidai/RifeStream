local events, keys, props, commands = {}, {}, {}, {}
local clock = 2
local track_list = {{type='sub',id=1,['external-filename']='primary.srt'}}
props.sid=1; props['secondary-sid']=false
props['secondary-sub-ass-override']='strip'; props['secondary-sub-delay']=1
props['secondary-sub-pos']=20; props['secondary-sub-visibility']=true
local manifest = {revision=1,data_revision=1,data_path='data',ass_path='E:\\Rife\\danmaku.ass',state='ready',count=3,
 settings={enabled=true,fontSize=24,opacity=100,speed=1,delay=0}}
local data={entries={{time=1,['end']=9},{time=1,['end']=5},{time=15,['end']=23}}}
local poll, reloads, adds = nil, 0, 0
local mp={
 get_property_number=function(name) if name=='time-pos' then return clock elseif name=='estimated-vf-fps' then return 96 else return type(props[name])=='number' and props[name] or nil end end,
 get_property_native=function(name) if name=='track-list' then return track_list else return props[name] end end,
 set_property_native=function(name,value) props[name]=value end,
 set_property=function(name,value) props[name]=value end,
 set_property_number=function(name,value) props[name]=value end,
 set_property_bool=function(name,value) props[name]=value end,
 add_periodic_timer=function(period,fn) assert(period==.5,'no low-FPS Lua motion timer');poll=fn end,
 register_event=function(name,fn) events[name]=fn end,
 add_key_binding=function(key,name,fn) keys[key]=fn end,
 register_script_message=function() end,osd_message=function() end,
 commandv=function(cmd,id)
  commands[#commands+1]=cmd
  if cmd=='sub-add' then adds=adds+1;track_list[2]={type='sub',id=adds+1,['external-filename']='e:/rife/danmaku.ass'};props.sid=adds+1 end
  if cmd=='sub-reload' then reloads=reloads+1 end
  if cmd=='sub-remove' then track_list[2]=nil end
  return true
 end,
}
package.preload['mp']=function() return mp end
package.preload['mp.utils']=function() return {parse_json=function(s) return s=='control' and manifest or data end,format_json=function() return '{}' end} end
os.getenv=function() return 'control' end
os.remove=function() end
io.open=function(path) return {read=function() return path end,close=function() end,write=function() end} end
dofile('native/mpv/danmaku.lua')
assert(adds==0,'never load subtitles before file-loaded')
events['file-loaded'](); poll()
assert(props.sid==1,'normal subtitles remain selected')
assert(props['secondary-sid']==2)
assert(props['secondary-sub-ass-override']=='no','do not strip ASS motion tags')
assert(props['user-data/distildrba-danmaku'].active==2)
assert(props['user-data/distildrba-danmaku'].fps==96)
poll(); poll(); poll(); assert(adds==1,'normalized slash/case track path must not add duplicates'); assert(reloads==0,'polling does not reload ASS')
clock=18;poll();assert(props['user-data/distildrba-danmaku'].active==1)
clock=2;poll();assert(props['user-data/distildrba-danmaku'].active==2,'rewind/seek uses MPV clock')
keys.d();assert(props['secondary-sid']==false)
assert(props['secondary-sub-ass-override']=='strip','restore previous secondary subtitle options')
assert(props['secondary-sub-delay']==1)
keys.d();assert(props['secondary-sid']==2)
manifest.settings.delay=16;manifest.revision=2;poll()
assert(props['secondary-sub-delay']==16,'native delay handles synchronization')
assert(reloads==0,'delay never regenerates/reloads track')
manifest.revision=3;manifest.data_revision=2;data.entries={};poll()
assert(adds==2);assert(props['secondary-sid']==3,'track IDs change after replacing an external subtitle')
assert(props['user-data/distildrba-danmaku'].active==0)
assert(props.sid==1)
events['end-file']();assert(props['secondary-sid']==false)
print('PASS: native ASS cadence, normalized track path/no duplicates, primary-subtitle preservation, toggle/restore, delay, seek and track reload')
