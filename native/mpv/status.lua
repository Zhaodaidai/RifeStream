local mp = require 'mp'
local utils = require 'mp.utils'
local path = os.getenv('RIFE_NATIVE_STATUS')
local session = os.getenv('RIFE_NATIVE_SESSION')
local progress_path = os.getenv('RIFE_PROGRESS')
local metadata = utils.parse_json(os.getenv('RIFE_PROGRESS_METADATA') or '{}') or {}
local playing = false
local last_saved
local last_status
local confirmed_position
local seek_pending = false
local sample_performance = os.getenv('RIFE_PERFORMANCE_SAMPLE') == '1'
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
    if (event.prefix and event.prefix:find('rife-cuda', 1, true)) or
       (event.text and event.text:find('rife-cuda', 1, true)) then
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
    local seeking = seek_pending or mp.get_property_bool('seeking', false) or
        mp.get_property_native('user-data/rife-seek-recovery') == true
    local buffering = mp.get_property_bool('paused-for-cache', false)
    -- time-pos can expose the requested seek time or a temporary zero while the
    -- demuxer waits for an uncached range. Commit only a restarted playback clock.
    if playing and not seeking and not buffering then
        local position = mp.get_property_number('playback-time') or mp.get_property_number('time-pos')
        if position and position == position and position >= 0 and position < math.huge then
            confirmed_position = position
            save_progress(position)
        end
    end
    local position = confirmed_position or last_saved or 0
    local value = {
        session_id = session,
        position = position,
        duration = mp.get_property_number('duration'),
        paused = mp.get_property_bool('pause', false),
        seeking = seeking,
        buffering = buffering,
        hwdec = mp.get_property('hwdec-current'),
        performance = sample_performance and {
            decoder_drops = mp.get_property_number('decoder-frame-drop-count'),
            output_drops = mp.get_property_number('frame-drop-count'),
            avsync = mp.get_property_number('avsync'),
            output_fps = mp.get_property_number('estimated-vf-fps'),
            mistimed = mp.get_property_number('mistimed-frame-count'),
        } or nil,
        danmaku = mp.get_property_native('user-data/rife-danmaku'),
    }
    -- Exclude the wall clock from identity: a paused, unchanged player writes nothing.
    local signature = utils.format_json(value)
    if signature ~= last_status then
        value.updated_at = os.time()
        if write_json(path, value) then last_status = signature end
    end
end

local timer = mp.add_periodic_timer(0.5, update)
local function sync_timer()
    if playing and not mp.get_property_bool('pause', false) then timer:resume() else timer:kill() end
end
mp.register_script_message('rife-set-context', function(text)
    local context = utils.parse_json(text)
    if not context then return end
    path, session, progress_path, metadata = context.status, context.session, context.progress, context.metadata or {}
    playing = false
    seek_pending = false
    confirmed_position = nil
    last_saved = nil
    last_status = nil
end)
mp.register_event('start-file', function()
    playing = false
    seek_pending = false
    confirmed_position = nil
    last_saved = nil
    last_status = nil
    timer:kill()
    startup_mark('start_file')
end)
mp.register_event('seek', function()
    seek_pending = true
    update()
end)
mp.observe_property('seeking', 'bool', function(_, value)
    -- seeking=false can precede the first presented frame. Only restart commits it.
    if value then seek_pending = true end
    update()
end)
mp.observe_property('paused-for-cache', 'bool', update)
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
    seek_pending = false
    update()
    sync_timer()
end)
mp.register_event('end-file', function(event)
    if playing and not seek_pending and
       mp.get_property_native('user-data/rife-seek-recovery') ~= true and
       event.reason == 'eof' then save_progress(last_saved or 0, true) end
    playing = false
    timer:kill()
    last_saved = nil
end)
mp.observe_property('pause', 'bool', function() update(); sync_timer() end)
mp.observe_property('user-data/rife-danmaku', 'native', update)
mp.register_event('shutdown', function()
    if playing then save_progress(confirmed_position) end
    if path then
        os.remove(path)
        os.remove(path .. '.tmp')
    end
end)
