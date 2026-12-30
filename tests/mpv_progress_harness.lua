-- Run via bundled mpv --script with RIFE_PROGRESS_TEST_SOURCE selecting the real status script.
local real_mp = require 'mp'
local real_utils = require 'mp.utils'
local timers, events, messages, observers = {}, {}, {}, {}
local latest = {}
local recovering = false
local position, paused = 10, true
local writes = {status=0, history=0}
local getenv, open, rename, remove = os.getenv, io.open, os.rename, os.remove
os.getenv = function(name)
    if name=='RIFE_NATIVE_STATUS' then return 'status' end
    if name=='RIFE_NATIVE_SESSION' then return 'session-a' end
    if name=='RIFE_PROGRESS' then return 'history' end
    if name=='RIFE_PROGRESS_METADATA' then return '{"title":"test episode"}' end
    return getenv(name)
end
io.open = function(path, mode)
    if path=='status.tmp' or path=='history.tmp' then
        local kind=path:match('^(%a+)')
        return {write=function(self, text) writes[kind]=writes[kind]+1; latest[kind]=real_utils.parse_json(text); return self end, close=function() return true end}
    end
    return open(path, mode)
end
os.rename=function(a,b) if b=='status' or b=='history' then return true end; return rename(a,b) end
os.remove=function(path) if path=='status' or path=='status.tmp' then return true end; return remove(path) end
package.loaded['mp']={
    enable_messages=function() end,
    register_event=function(name, fn) events[name]=fn end,
    register_script_message=function(name, fn) messages[name]=fn end,
    observe_property=function(name, _, fn) observers[name]=fn end,
    add_periodic_timer=function(_,fn) timers[#timers+1]=fn;return {resume=function() end,kill=function() end} end,
    get_property_number=function(name) if name=='time-pos' then return position elseif name=='duration' then return 900 end end,
    get_property_bool=function(name,default) if name=='pause' then return paused else return default end end,
    get_property=function() return 'nvdec' end,
    get_property_native=function(name) if name=='user-data/rife-seek-recovery' then return recovering end end,
    commandv=function() end,
}
local ok, err=pcall(function()
    dofile(getenv('RIFE_PROGRESS_TEST_SOURCE'))
    events['file-loaded'](); events['playback-restart']()
    for _=1,20 do timers[1]() end
    local idle_status, idle_history=writes.status,writes.history
    paused=false; position=11; timers[1]()
    paused=true; position=12; timers[1]()
    local paused_status=writes.status
    for _=1,20 do timers[1]() end
    local pause_duplicates=writes.status-paused_status
    messages['rife-set-context'](real_utils.format_json({status='status',session='session-b',progress='history',metadata={title='test episode'}}))
    events['playback-restart']()
    assert(pause_duplicates==0 and idle_history==1 and writes.history==4)
    -- keep-open reaches EOF without end-file; persist a zero resume clock immediately.
    position=900; timers[1]()
    observers['eof-reached']('eof-reached',true)
    assert(latest.history.completed==true and latest.history.position==0, 'EOF must clear saved progress: '..real_utils.format_json(latest.history))
    assert(latest.status.completed==true and latest.status.position==900, 'live EOF clock must stay at the end')
    local completed_writes=writes.history
    timers[1](); events.shutdown()
    assert(writes.history==completed_writes, 'timer/shutdown must not overwrite completed progress')
    -- A real backward seek starts a new unfinished viewing position.
    position=40; events['playback-restart']()
    assert(latest.history.position==40 and latest.history.completed==false, 'replay must save new progress')
    events['end-file']({reason='stop'})
    assert(latest.history.position==40 and latest.history.completed==false, 'manual stop must retain resume')
    events['start-file'](); position=80; events['playback-restart']()
    events['end-file']({reason='eof'})
    assert(latest.history.position==0 and latest.history.completed==true, 'end-file EOF must clear progress too')
    events['start-file'](); position=100; events['playback-restart']()
    events.seek(); observers['eof-reached']('eof-reached',true)
    assert(latest.history.position==100 and latest.history.completed==false, 'unconfirmed seek EOF must not complete')
    events['playback-restart'](); recovering=true
    observers['eof-reached']('eof-reached',true)
    assert(latest.history.position==100 and latest.history.completed==false, 'seek recovery EOF must not complete')
    recovering=false
    print('COMPLETED_PROGRESS_VERIFIED keep_open_zero=true shutdown_preserved=true replay_resumes=true manual_stop_retained=true seek_guard=true')
    local result={paused_ticks=20,initial_status_writes=idle_status,initial_history_writes=idle_history,repeated_pause_status_writes=pause_duplicates,context_rebind=true}
    print('NATIVE_PROGRESS_PROBE='..real_utils.format_json(result))
end)
package.loaded['mp']=real_mp;os.getenv=getenv;io.open=open;os.rename=rename;os.remove=remove
if not ok then print('NATIVE_PROGRESS_ERROR='..tostring(err)) end
real_mp.commandv('quit',ok and 0 or 1)
