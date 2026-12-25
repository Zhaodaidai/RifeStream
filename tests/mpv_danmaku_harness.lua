local events, keys, props, messages = {}, {}, {}, {}
local poll, publishes = nil, 0
props.sid, props['secondary-sid'] = 1, 2
local manifest = {revision=1,session_id='demo',state='ready',count=2,settings={enabled=true}}
local mp = {
    create_osd_overlay=function() error('Lua must never render glyphs') end,
    get_property_number=function() error('Lua must never sample animation time') end,
    get_property_native=function(name) return props[name] end,
    set_property_native=function(name,value)
        props[name]=value
        if name=='user-data/rife-danmaku-context' and value then publishes=publishes+1 end
    end,
    observe_property=function() error('Lua must not observe frame positions') end,
    add_periodic_timer=function(period,fn) assert(period==.5); poll=fn end,
    register_event=function(name,fn) events[name]=fn end,
    add_key_binding=function(key,_,fn) keys[key]=fn end,
    register_script_message=function(name,fn) messages[name]=fn end,
    osd_message=function() end, msg={error=function() end},
}
package.preload['mp']=function() return mp end
package.preload['mp.utils']=function() return {
    parse_json=function() return manifest end, format_json=function() return '{}' end,
} end
os.getenv=function(name) if name=='RIFE_DANMAKU' then return 'control.json' end end
io.open=function() return {read=function() return '' end,close=function() end,write=function() end} end
dofile('native/mpv/danmaku.lua')
assert(publishes==1)
poll(); assert(publishes==1)
events['file-loaded'](); assert(publishes==2)
keys.d(); assert(props['user-data/rife-danmaku-enabled']==false)
keys.d(); assert(props['user-data/rife-danmaku-enabled']==true)
manifest.settings.enabled=false; manifest.revision=2; poll()
assert(props['user-data/rife-danmaku-enabled']==nil)
messages['rife-set-context']('next.json')
assert(props['user-data/rife-danmaku-context'].path=='next.json')
messages['rife-native-failed']('test failure')
assert(props['user-data/rife-danmaku'].state=='error')
assert(props['user-data/rife-danmaku'].renderer=='dcomp-d2d')
assert(props.sid==1 and props['secondary-sid']==2)
print('PASS native-only bridge: no Lua rendering or frame observation; revision, reload, toggle, failure, subtitles')