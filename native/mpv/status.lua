local mp = require 'mp'
local utils = require 'mp.utils'
local path = os.getenv('DISTILDRBA_NATIVE_STATUS')
local session = os.getenv('DISTILDRBA_NATIVE_SESSION')
local progress_path = os.getenv('DISTILDRBA_PROGRESS')
local metadata = utils.parse_json(os.getenv('DISTILDRBA_PROGRESS_METADATA') or '{}') or {}
local playing = false
local last_saved
local startup_ready = os.getenv('RIFE_STARTUP_READY')
local startup_events = {}
local startup_origin = startup_ready and mp.get_time() or nil

local function startup_mark(name)
    if not startup_ready then return end
    for _, event in ipairs(startup_events) do
        if event.name == name then return end
    end
    startup_events[#startup_events + 1] = {
        name = name,
        elapsed_ms = (mp.get_time() - startup_origin) * 1000,
    }
end

startup_mark('script_loaded')

mp.enable_messages('error')
mp.register_event('log-message', function(event)
    if (event.prefix and event.prefix:find('distildrba-cuda', 1, true)) or
       (event.text and event.text:find('distildrba-cuda', 1, true)) then
        mp.commandv('quit', 4)
    end
end)

local function write_json(destination, value)
    local temporary = destination .. '.tmp'
    local file = io.open(temporary, 'wb')
    if not file then return false end
    local written = file:write(utils.format_json(value))
    local closed = file:close()
    if written and closed then
        if os.rename(temporary, destination) then return true end
        -- Windows rename cannot replace an existing file.
        if package.config:sub(1, 1) == '\\' and os.remove(destination) and
           os.rename(temporary, destination) then
            return true
        end
    end
    os.remove(temporary)
    return false
end

local function save_progress(position, completed)
    if not progress_path or position == nil or (position == last_saved and not completed) then return end
    metadata.session_id = session
    metadata.position = position
    metadata.completed = completed == true
    if write_json(progress_path, metadata) then
        last_saved = position
    end
end

local function update()
    if not path or not session then return end
    local position = mp.get_property_number('time-pos')
    if not position then return end
    if playing and not mp.get_property_bool('seeking', false) then
        save_progress(position)
    end
    write_json(path, {
        session_id = session,
        position = position,
        duration = mp.get_property_number('duration'),
        paused = mp.get_property_bool('pause', false),
        hwdec = mp.get_property('hwdec-current'),
        performance = os.getenv('RIFE_PERFORMANCE_SAMPLE') == '1' and {
            decoder_drops = mp.get_property_number('decoder-frame-drop-count'),
            output_drops = mp.get_property_number('frame-drop-count'),
            avsync = mp.get_property_number('avsync'),
            output_fps = mp.get_property_number('estimated-vf-fps'),
            mistimed = mp.get_property_number('mistimed-frame-count'),
        } or nil,
        danmaku = mp.get_property_native('user-data/distildrba-danmaku'),
        updated_at = os.time(),
    })
end

mp.add_periodic_timer(0.5, update)
mp.register_event('start-file', function() startup_mark('start_file') end)
mp.register_event('video-reconfig', function() startup_mark('video_reconfig') end)
mp.register_event('file-loaded', function()
    startup_mark('file_loaded')
    update()
end)
mp.register_event('playback-restart', function()
    if startup_ready then
        startup_mark('playback_restart')
        if write_json(startup_ready, {event = 'playback-restart', milestones = startup_events}) then
            startup_ready = nil
        end
    end
    playing = true
    update()
end)
mp.register_event('end-file', function(event)
    if playing and event.reason == 'eof' then save_progress(last_saved or 0, true) end
    playing = false
    last_saved = nil
end)
mp.observe_property('pause', 'bool', update)
mp.register_event('shutdown', function()
    if playing then save_progress(mp.get_property_number('time-pos')) end
    if path then
        os.remove(path)
        os.remove(path .. '.tmp')
    end
end)
