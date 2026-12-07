local mp=require 'mp'
local utils=require 'mp.utils'
local path=os.getenv('DISTILDRBA_NATIVE_STATUS')
local started=false
local saved
local function status()
    local file=assert(io.open(path,'rb'),'status file missing')
    local value=assert(utils.parse_json(file:read('*a')));file:close();return value
end
local function check(fn)
    local ok,err=pcall(fn)
    if not ok then print('MPV_CLOCK_ERROR='..tostring(err));mp.commandv('quit',1) end
end
mp.register_event('playback-restart',function()
    if started then return end
    started=true
    mp.add_timeout(.6,function() mp.set_property_bool('pause',true) end)
    mp.add_timeout(.9,function() check(function() saved=status();assert(saved.paused) end) end)
    mp.add_timeout(2.1,function() check(function()
        local next=status();assert(next.paused);assert(next.position==saved.position)
        print('MPV_CLOCK_PAUSE='..utils.format_json({position=next.position,unchanged_timestamp=next.updated_at==saved.updated_at}))
        mp.set_property_bool('pause',false)
    end) end)
    mp.add_timeout(2.9,function() check(function()
        local next=status();assert(not next.paused);assert(next.position>saved.position)
        mp.commandv('seek','3','absolute+exact')
    end) end)
    mp.add_timeout(3.7,function() check(function()
        local next=status();assert(next.position>=3);assert(not next.paused)
        print('MPV_CLOCK_RESUME_SEEK='..utils.format_json({position=next.position,paused=next.paused}))
        mp.commandv('quit',0)
    end) end)
end)
