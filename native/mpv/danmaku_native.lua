-- The player can spend several seconds opening the stream before a window exists.
-- Start the watchdog only once playback has loaded. A late GPU can take over.
local mp = require 'mp'
local alive_key = 'user-data/rife-pc-danmaku-alive'
local context_key = 'user-data/rife-danmaku-context'
return function(set_osd)
    local watchdog, failed
    local function cancel()
        if watchdog then watchdog:kill(); watchdog = nil end
    end
    local function fallback(reason)
        cancel()
        mp.msg.warn('PC GPU danmaku fallback: ' .. tostring(reason))
        mp.set_property_native(context_key, nil)
        set_osd(true)
    end
    mp.register_script_message('rife-native-failed', function(reason)
        failed = true
        fallback(reason)
    end)
    mp.observe_property(alive_key, 'bool', function(_, alive)
        if alive and not failed then cancel(); set_osd(false) end
    end)
    mp.register_event('file-loaded', function()
        cancel()
        if failed or mp.get_property_native(alive_key) then return end
        watchdog = mp.add_timeout(8, function()
            if not mp.get_property_native(alive_key) then fallback('renderer did not start') end
        end)
    end)
    mp.register_event('end-file', cancel)
    return function(path, control)
        mp.set_property_native(context_key, control and {
            path=path, session=control.session_id, revision=control.revision,
        } or nil)
    end
end
