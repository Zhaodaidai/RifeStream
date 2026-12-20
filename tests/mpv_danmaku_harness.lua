local events, keys, props, observers, messages = {}, {}, {}, {}, {}
local clock, poll = 2
props.sid, props['secondary-sid'] = 1, 2
props['osd-dimensions'] = {w=1280,h=720}
local manifest = {revision=1,session_id='demo',data_path='data',state='ready',count=2,
    settings={enabled=true,fontSize=24,opacity=100,delay=0}}
local data = {entries={
    {time=1,['end']=81,mode=1,width=72,y=0,text='rolling'},
    {time=1,['end']=5,mode=5,width=54,y=36,text='fixed'},
}}
local overlay = {data='',update=function(self) self.visible=true end,remove=function(self) self.visible=false end}
local mp = {
    create_osd_overlay=function(kind) assert(kind=='ass-events'); return overlay end,
    get_property_number=function(name) if name=='time-pos' then return clock end end,
    get_property_native=function(name) return props[name] end,
    set_property_native=function(name,value) assert(name=='user-data/rife-danmaku'); props[name]=value end,
    observe_property=function(name,_,fn) observers[name]=fn end,
    add_periodic_timer=function(period,fn) assert(period==.5); poll=fn end,
    register_event=function(name,fn) events[name]=fn end,
    add_key_binding=function(key,_,fn) keys[key]=fn end,
    register_script_message=function(name,fn) messages[name]=fn end,
    osd_message=function() end,
    commandv=function(cmd) error('unexpected player command: '..cmd) end,
}
package.preload['mp']=function() return mp end
package.preload['mp.utils']=function() return {
    parse_json=function(s) if s=='data' then return data else return manifest end end,
    format_json=function() return '{}' end,
} end
os.getenv=function(name) if name=='RIFE_DANMAKU' then return 'control.json' end end
io.open=function(path) return {read=function() return path end,close=function() end,write=function() end} end
dofile('native/mpv/danmaku.lua')
assert(not overlay.visible)
events['file-loaded'](); poll()
assert(overlay.visible and props['user-data/rife-danmaku'].active==2)
local before = overlay.data
props.sid, props['secondary-sid'] = 2, 1
observers['time-pos'](); assert(before==overlay.data)
props.sid, props['secondary-sid'] = false, false
clock=50; observers['time-pos']()
assert(overlay.data:find('rolling') and not overlay.data:find('fixed'))
clock=2; observers['time-pos'](); assert(before==overlay.data)
keys.d(); assert(not overlay.visible)
keys.d(); assert(overlay.visible)
manifest.settings.delay=16; manifest.revision=2; poll(); assert(not overlay.visible)
clock=18; observers['time-pos'](); assert(before==overlay.data)
manifest.settings.fontSize=36; manifest.revision=3; poll(); assert(overlay.data:find('fs36.00',1,true))
assert(props.sid==false and props['secondary-sid']==false)
events['end-file'](); assert(not overlay.visible)
messages['rife-set-context']('next.json'); assert(not overlay.visible)
events['file-loaded'](); assert(overlay.visible)
print('PASS: independent overlay, both subtitle slots, toggle, slow motion, seek, delay, size, next file')
