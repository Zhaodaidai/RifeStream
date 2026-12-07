-- Stable local-MPV bridge: playlist navigation and desktop commands replace
-- the current file inside the existing MPV process.
local mp = require 'mp'
local utils = require 'mp.utils'
local control_path = os.getenv('RIFE_LOCAL_CONTROL')
local request_path = os.getenv('RIFE_LOCAL_REQUEST')
local queue_path = os.getenv('RIFE_LOCAL_QUEUE')
local last_revision = 1
local active_session = os.getenv('DISTILDRBA_NATIVE_SESSION')

local function read(path)
    if not path then return nil end
    local f = io.open(path, 'rb'); if not f then return nil end
    local v = utils.parse_json(f:read('*a')); f:close(); return v
end
local function write(path, value)
    if not path then return end
    local f = io.open(path .. '.tmp', 'wb'); if not f then return end
    f:write(utils.format_json(value)); f:close()
    os.remove(path); os.rename(path .. '.tmp', path)
end
local function request(id)
    if id then write(request_path, {id=id, session=active_session, at=os.time(), source='mpv'}) end
end
local function step(direction)
    local queue = read(queue_path) or {}
    local index
    for i, item in ipairs(queue.items or {}) do if item.id == queue.current_id then index = i; break end end
    index = (index or 1) + direction
    if queue.items and queue.items[index] then request(queue.items[index].id) end
end
mp.register_script_message('rife_queue_next', function() step(1) end)
mp.register_script_message('rife_queue_prev', function() step(-1) end)
local function show_queue()
    local queue = read(queue_path) or {}
    local items = {}
    for _, item in ipairs(queue.items or {}) do
        items[#items+1] = {title=item.title or item.id, active=item.id == queue.current_id,
            value={'script-message', 'rife_queue_play', item.id}}
    end
    mp.commandv('script-message-to', 'uosc', 'open-menu', utils.format_json({
        type='rife-playlist', title='播放队列', items=items,
    }))
end
mp.register_script_message('rife_queue_show', show_queue)
mp.register_script_message('rife_queue_play', request)
mp.add_key_binding('shift+p', 'rife-playlist', show_queue)
mp.add_key_binding('shift+n', 'rife-next', function() mp.commandv('script-message', 'rife_queue_next') end)
mp.add_key_binding('shift+b', 'rife-previous', function() mp.commandv('script-message', 'rife_queue_prev') end)

local _ucrt
local function setenv(name, value)
    local crt = assert(_ucrt, 'LuaJIT UCRT environment bridge unavailable')
    if crt._putenv_s(name, tostring(value or '')) ~= 0 then error('Unable to update MPV process environment') end
end
local ffi_ok, ffi = pcall(require, 'ffi')
if ffi_ok then
    local ok = pcall(ffi.cdef, 'int _putenv_s(const char *name, const char *value);')
    if ok then local loaded, library = pcall(ffi.load, 'ucrtbase'); if loaded then _ucrt = library end end
end

local pending
mp.add_hook('on_load', 50, function()
    if not pending then return end
    local command = pending
    pending = nil
    local ok, err = pcall(function()
            local item = command.item
            active_session = command.session
            for name, value in pairs({
                DISTILDRBA_NATIVE_ENGINE=command.engine,
                DISTILDRBA_NATIVE_WIDTH=command.width,
                DISTILDRBA_NATIVE_HEIGHT=command.height,
                DISTILDRBA_OUTPUT_WIDTH=command.output_width,
                DISTILDRBA_OUTPUT_HEIGHT=command.output_height,
                RIFE_FACTOR=command.factor,
                DISTILDRBA_NATIVE_SESSION=command.session,
                DISTILDRBA_NATIVE_STATUS=command.root .. '/var/mpv-' .. command.session .. '.json',
                DISTILDRBA_PROGRESS=command.progress,
                DISTILDRBA_PROGRESS_METADATA=utils.format_json({title=item.title,official_url=item.source,online_work=item.online_work}),
                DISTILDRBA_DANMAKU=command.directory .. '/danmaku-control.json',
            }) do setenv(name, value) end
            mp.commandv('vf', 'remove', '@rife')
            mp.commandv('script-message-to', 'status', 'rife-set-context', utils.format_json({
                session=command.session,
                status=command.root .. '/var/mpv-' .. command.session .. '.json',
                progress=command.progress,
                metadata={title=item.title,official_url=item.source,online_work=item.online_work},
            }))
            mp.commandv('script-message-to', 'danmaku', 'rife-set-context', command.directory .. '/danmaku-control.json')
            mp.set_property('force-media-title', item.title or '')
            if not command.test_mode then mp.commandv('vf', 'add', '@rife:distildrba-cuda') end
    end)
    if not ok then mp.msg.error('RIFE queue reload failed: ' .. tostring(err)) end
end)
local function apply(command)
    pending = command
    local function escape(value) return tostring(value or ''):gsub('\\', '\\\\'):gsub(',', '\\,') end
    local options = {'start=' .. tostring(command.start),
        'http-proxy=' .. escape(command.media.http_proxy or ''),
        'http-header-fields=' .. escape(table.concat(command.media.headers or {}, ','))}
    if command.media.audio then options[#options+1] = 'audio-file=' .. escape(command.media.audio) end
    if command.length > 0 then options[#options+1] = 'length=' .. tostring(command.length) end
    -- Explicitly reset the previous file's format when switching DASH -> other media.
    options[#options+1] = 'demuxer-lavf-format=' .. (command.input_format or '')
    if command.input_format == 'dash' then
        options[#options+1] = 'demuxer-lavf-o-append=' .. escape('protocol_whitelist=file,http,https,tcp,tls,crypto')
    end
    if command.media.video:find('%.m3u8') then options[#options+1] = 'demuxer-lavf-o-append=' .. escape('http_persistent=0,allowed_extensions=ALL,extension_picky=0') end
    local ok, err = pcall(mp.commandv, 'loadfile', command.media.video, 'replace', '-1', table.concat(options, ','))
    if not ok then pending = nil; mp.msg.error('RIFE queue loadfile failed: ' .. tostring(err)) end
end

local function poll()
    local command = read(control_path)
    if command and command.revision and command.revision > last_revision then
        last_revision = command.revision
        apply(command)
    end
end
mp.add_periodic_timer(0.2, poll)
mp.register_event('end-file', function(event)
    if event.reason == 'eof' then mp.commandv('script-message', 'rife_queue_next') end
end)
