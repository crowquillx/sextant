-- Writes the unique items of Path of Building, one JSON text a line, for `gen_unique_versions.py`.
-- Run it in the `src` folder of a checkout, with what its own tests need (LuaJIT and lua-utf8):
--
--     LUA_PATH='../runtime/lua/?.lua;../runtime/lua/?/init.lua;;' luajit <this file> <out file>
--
-- Path of Building puts some of them together while it starts ("Watcher's Eye" from its list of
-- modifiers), so its data files alone do not hold them all.
local out = assert(io.open(arg[1], "wb"))
dofile("HeadlessWrapper.lua")
for _, uniques in pairs(data.uniques) do
	for _, text in ipairs(uniques) do
		text = text:gsub('[%c"\\]', function(c) return string.format("\\u%04x", c:byte()) end)
		out:write('"', text, '"\n')
	end
end
out:close()
