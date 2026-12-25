-- What Path of Building expects from its host program, SimpleGraphic, for running without a
-- window. Follows PoB's own HeadlessWrapper.lua and _SimpleGraphic.def.lua (MIT, Path of
-- Building Community), which installed copies of PoB don't ship.
--
-- Differences from those files:
--   * PoB's folder is never written to: files opened for writing go to the null device,
--     os.remove/os.rename/os.execute/io.popen do nothing, and there is no network (lcurl is
--     absent, LaunchSubScript starts nothing).
--   * Relative paths are PoB's folder, whatever the process's working directory is.
--   * Inflate/Deflate work (Rust's flate2), so timeless jewels and build codes load.
--   * print and ConPrintf go to standard error.
--
-- Rust sets `__sextant` before this runs: scriptDir, luaDir, userDir, nullDevice, eprint,
-- inflate, deflate and timeMs.

local host = __sextant
local scriptDir = host.scriptDir
local nullDevice = host.nullDevice

-- Paths --------------------------------------------------------------------------------------

local function isAbsolute(path)
	return path:match("^/") or path:match("^%a:[/\\]") or path:match("^[/\\][/\\]")
end

local function resolve(path)
	if type(path) ~= "string" or isAbsolute(path) then
		return path
	end
	return scriptDir .. "/" .. path:gsub("^%./", "")
end

local refused = "Sextant runs Path of Building without changing its files"

local io_open, io_lines = io.open, io.lines
function io.open(path, mode)
	mode = mode or "r"
	if mode:find("[wa+]") then
		return io_open(nullDevice, "wb")
	end
	-- A first.run file makes PoB update itself before anything else.
	if type(path) == "string" and path:match("first%.run$") then
		return nil, "first.run: " .. refused
	end
	return io_open(resolve(path), mode)
end
function io.lines(path, ...)
	if path == nil then
		return io_lines()
	end
	return io_lines(resolve(path), ...)
end
local io_output = io.output
function io.output(file)
	if type(file) == "string" then
		return io_output(nullDevice)
	end
	return io_output(file)
end
io.popen = function() return nil, refused end
-- Lua's own loader skips a first line starting with '#' (PoB's Launch.lua has one); this one
-- does too, keeping line numbers.
function loadfile(path, ...)
	path = resolve(path)
	local file, err = io_open(path, "rb")
	if not file then
		return nil, err
	end
	local text = file:read("*a")
	file:close()
	if text:sub(1, 1) == "#" then
		text = text:gsub("^[^\n]*", "", 1)
	end
	return load(text, "@" .. path, ...)
end
function dofile(path)
	local func, err = loadfile(path)
	if not func then
		error(err, 2)
	end
	return func()
end
os.remove = function() return nil, refused end
os.rename = function() return nil, refused end
os.execute = function() return nil end
os.exit = function() error("os.exit: " .. refused) end
os.tmpname = function() return nullDevice end

print = function(...)
	local parts = { }
	for i = 1, select("#", ...) do
		parts[i] = tostring((select(i, ...)))
	end
	host.eprint(table.concat(parts, "\t"))
end

-- Libraries ----------------------------------------------------------------------------------

package.path = scriptDir .. "/?.lua;" .. (host.luaDir and (host.luaDir .. "/?.lua;" .. host.luaDir .. "/?/init.lua;") or "") .. scriptDir .. "/lua/?.lua;" .. scriptDir .. "/lua/?/init.lua"
package.cpath = ""
arg = { }

local l_require = require
function require(name)
	-- No network: PoB checks for lcurl and does without it, as under HeadlessWrapper.lua.
	if name == "lcurl.safe" or name == "lcurl" or name == "lzip" or name == "socket" or name == "socket.core" then
		return nil
	end
	return l_require(name)
end

-- SimpleGraphic ------------------------------------------------------------------------------

__callbackTable__ = { }

function runCallback(name, ...)
	if __callbackTable__[name] then
		return __callbackTable__[name](...)
	elseif __mainObject__ and __mainObject__[name] then
		return __mainObject__[name](__mainObject__, ...)
	end
end

function SetCallback(name, func) __callbackTable__[name] = func end
function GetCallback(name) return __callbackTable__[name] end
function SetMainObject(object) __mainObject__ = object end

local imageHandleClass = { }
imageHandleClass.__index = imageHandleClass
function NewImageHandle() return setmetatable({ }, imageHandleClass) end
function imageHandleClass:Load() self.valid = true end
function imageHandleClass:LoadArtRectangle() end
function imageHandleClass:LoadArtArcBand() end
function imageHandleClass:Unload() self.valid = false end
function imageHandleClass:IsValid() return self.valid end
function imageHandleClass:IsLoading() return false end
function imageHandleClass:SetLoadingPriority() end
function imageHandleClass:ImageSize() return 1, 1 end
function NewArtHandle() end

function GetVirtualScreenSize() return 1920, 1080 end
function GetScreenSize() return 1920, 1080 end
function GetScreenScale() return 1 end
function SetClearColor() end
function SetDrawLayer() end
function GetDrawLayer() return 0 end
function SetViewport() end
function SetBlendMode() end
function SetDrawColor() end
function GetDrawColor() return 1, 1, 1, 1 end
function SetDPIScaleOverridePercent() end
function GetDPIScaleOverridePercent() return 1 end
function DrawImage() end
function DrawImageQuad() end
function DrawString() end
function DrawStringWidth() return 1 end
function DrawStringCursorIndex() return 0 end
function StripEscapes(text)
	local s = text:gsub("%^%d", ""):gsub("%^x%x%x%x%x%x%x", "")
	return s
end
function GetAsyncCount() return 0 end
function RenderInit() end
function NewFileSearch() end
function GetCloudProvider() return nil, nil, nil end
function SetWindowTitle() end
function GetCursorPos() return 0, 0 end
function SetCursorPos() end
function ShowCursor() end
function IsKeyDown() return false end
function Copy() end
function Paste() end
function Deflate(data, isGzip) return host.deflate(data, isGzip) end
function Inflate(data) return host.inflate(data) end
function GetTime() return host.timeMs() end
function GetScriptPath() return scriptDir end
function GetRuntimePath() return scriptDir end
function GetUserPath() return host.userDir end
function MakeDir() return true end
function RemoveDir() end
function SetWorkDir() end
function GetWorkDir() return scriptDir end
function LaunchSubScript() end
function AbortSubScript() end
function IsSubScriptRunning() return false end
function LoadModule(name, ...)
	if not name:match("%.lua") then
		name = name .. ".lua"
	end
	local func, err = loadfile(name)
	if func then
		if __hunt_modcache and name:match("ModCache%.lua$") then
			return __hunt_modcache(func(...))
		end
		return func(...)
	end
	error("LoadModule() error loading '" .. name .. "': " .. err)
end
function PLoadModule(name, ...)
	if not name:match("%.lua") then
		name = name .. ".lua"
	end
	local func, err = loadfile(name)
	if func then
		return PCall(func, ...)
	end
	error("PLoadModule() error loading '" .. name .. "': " .. err)
end
function PCall(func, ...)
	local ret = { pcall(func, ...) }
	if ret[1] then
		table.remove(ret, 1)
		return nil, unpack(ret)
	end
	return ret[2]
end
function ConPrintf(fmt, ...) host.eprint(string.format(fmt, ...)) end
function ConPrintTable() end
function ConExecute() end
function ConClear() end
function SpawnProcess() end
function OpenURL() end
function SetProfiling() end
function TakeScreenshot() end
function Restart() end
function Exit() end
function SetForeground() end

-- Start --------------------------------------------------------------------------------------

dofile("Launch.lua")
-- Use PoB's mod cache rather than parsing every modifier again (HeadlessWrapper.lua reads $CI).
__mainObject__.continuousIntegrationMode = false
runCallback("OnInit")
runCallback("OnFrame")
if __mainObject__.promptMsg then
	error(tostring(__mainObject__.promptMsg), 0)
end
build = __mainObject__.main.modes["BUILD"]
