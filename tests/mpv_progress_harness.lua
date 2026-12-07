-- Run via bundled mpv --script with RIFE_PROGRESS_TEST_SOURCE selecting the real status script.
local real_mp = require 'mp'
local real_utils = require 'mp.utils'
local timers, events, messages = {}, {}, {}
local position, paused = 10, true
local writes = {status=0, history=0}
local getenv, open, rename, remove = os.getenv, io.open, os.rename, os.remove
os.getenv = function(name)
    if name=='DISTILDRBA_NATIVE_STATUS' then return 'status' end
    if name=='DISTILDRBA_NATIVE_SESSION' then return 'session-a' end
    if name=='DISTILDRBA_PROGRESS' then return 'history' end
    if name=='DISTILDRBA_PROGRESS_METADATA' then return '{}' end
    if name=='RIFE_STARTUP_READY' or name=='RIFE_PERFORMANCE_SAMPLE' then return nil end
    return getenv(name)
end
io.open = function(path, mode)
    if path=='status.tmp' or path=='history.tmp' then
        local kind=path:match('^(%a+)')
        return {write=function(self, text) writes[kind]=writes[kind]+1; return self end, close=function() return true end}
    end
    return open(path, mode)
end
os.rename=function(a,b) if b=='status' or b=='history' then return true end; return rename(a,b) end
os.remove=function(path) if path=='status' or path=='status.tmp' then return true end; return remove(path) end
package.loaded['mp']={
    enable_messages=function() end,
    register_event=function(name, fn) events[name]=fn end,
    register_script_message=function(name, fn) messages[name]=fn end,
    observe_property=function() end,
    add_periodic_timer=function(_,fn) timers[#timers+1]=fn;return {resume=function() end,kill=function() end} end,
    get_property_number=function(name) if name=='time-pos' then return position elseif name=='duration' then return 900 end end,
    get_property_bool=function(name,default) if name=='pause' then return paused else return default end end,
    get_property=function() return 'nvdec' end,
    get_property_native=function() return nil end,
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
    messages['rife-set-context'](real_utils.format_json({status='status',session='session-b',progress='history',metadata={}}))
    events['playback-restart']()
    local result={paused_ticks=20,initial_status_writes=idle_status,initial_history_writes=idle_history,repeated_pause_status_writes=pause_duplicates,context_rebind=true}
    print('NATIVE_PROGRESS_PROBE='..real_utils.format_json(result))
end)
package.loaded['mp']=real_mp;os.getenv=getenv;io.open=open;os.rename=rename;os.remove=remove
if not ok then print('NATIVE_PROGRESS_ERROR='..tostring(err)) end
real_mp.commandv('quit',ok and 0 or 1)
