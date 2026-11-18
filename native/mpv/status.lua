local mp = require 'mp'
local utils = require 'mp.utils'
local path = os.getenv('DISTILDRBA_NATIVE_STATUS')
local session = os.getenv('DISTILDRBA_NATIVE_SESSION')

mp.enable_messages('error')
mp.register_event('log-message', function(event)
    if (event.prefix and event.prefix:find('distildrba-cuda', 1, true)) or
       (event.text and event.text:find('distildrba-cuda', 1, true)) then
        mp.commandv('quit', 4)
    end
end)

local function update()
    if not path or not session then return end
    local position = mp.get_property_number('time-pos')
    if not position then return end
    local data = utils.format_json({
        session_id = session,
        position = position,
        duration = mp.get_property_number('duration'),
        paused = mp.get_property_bool('pause', false),
        hwdec = mp.get_property('hwdec-current'),
        danmaku = mp.get_property_native('user-data/distildrba-danmaku'),
        updated_at = os.time(),
    })
    local temporary = path .. '.tmp'
    local file = io.open(temporary, 'wb')
    if not file then return end
    file:write(data)
    file:close()
    os.remove(path)
    os.rename(temporary, path)
end

mp.add_periodic_timer(0.5, update)
mp.register_event('file-loaded', update)
mp.observe_property('pause', 'bool', update)
mp.register_event('shutdown', function()
    if path then
        os.remove(path)
        os.remove(path .. '.tmp')
    end
end)
