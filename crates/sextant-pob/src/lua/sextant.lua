-- Sextant's questions to Path of Building, asked through PoB's own code.
--
-- Runs after PoB has started (see host.lua, or PoB's own HeadlessWrapper.lua, which the
-- reference script in tests/ uses). Defines four global functions that return plain tables:
--   sextant_load(xml)                 load a build and return its main numbers
--   sextant_import(json)              load a character of the official site, as PoB imports it
--   sextant_compare(itemText, slot)   what equipping a copied item would change
--   sextant_version()                 PoB's version number from manifest.xml
--
-- The comparison is PoB's own: the item tooltip in the Items tab is built with a stand-in
-- calculator that remembers every slot PoB tries and the numbers it gets. So the slots, the
-- order they are offered in and the numbers are exactly what PoB would show when the item is
-- pasted and hovered.

local STATS = {
	"FullDPS", "CombinedDPS", "TotalDPS", "TotalDot", "Life", "EnergyShield", "Mana", "Spirit", "Ward", "TotalEHP",
	"Armour", "Evasion", "FireResist", "ColdResist", "LightningResist", "ChaosResist",
	"BlockChance", "SpellBlockChance", "SpellSuppressionChance", "EffectiveMovementSpeedMod",
	"LifeRegenRecovery", "Str", "Dex", "Int",
}

local function finite(v)
	return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

-- The numbers Sextant shows, from one PoB output table.
local function pick(output)
	local out = { }
	if type(output) ~= "table" then
		return out
	end
	for _, k in ipairs(STATS) do
		if finite(output[k]) then
			out[k] = output[k]
		end
	end
	if type(output.Minion) == "table" and finite(output.Minion.CombinedDPS) then
		out.MinionDPS = output.Minion.CombinedDPS
	end
	return out
end

-- Objects are made with `new("X"):X(...)` in current PoB and `new("X", ...)` in older ones.
local function make(className, ...)
	local ok, obj = pcall(function(...)
		local o = new(className)
		return o[className](o, ...)
	end, ...)
	if ok and obj then
		return obj
	end
	return new(className, ...)
end

local function promptError()
	local msg = launch and launch.promptMsg
	if msg then
		launch.promptMsg = nil
		return tostring(msg)
	end
end

local function mainSkillName()
	local ok, name = pcall(function()
		local skill = build.calcsTab.mainEnv.player.mainSkill
		return skill.activeEffect.grantedEffect.name
	end)
	if ok and type(name) == "string" then
		return name
	end
end

function sextant_version()
	return launch and launch.versionNumber or "?"
end

function sextant_load(xmlText)
	__mainObject__.main:SetMode("BUILD", false, "Sextant", xmlText)
	runCallback("OnFrame")
	local err = promptError()
	if err then
		return { error = err }
	end
	build = __mainObject__.main.modes["BUILD"]
	if not build or not build.calcsTab or not build.calcsTab.mainOutput then
		return { error = "Path of Building did not load the build" }
	end
	local _, base = build.calcsTab:GetMiscCalculator()
	return {
		level = build.characterLevel,
		className = build.spec and build.spec.curClassName,
		ascendancy = build.spec and build.spec.curAscendClassName,
		mainSkill = mainSkillName(),
		stats = pick(base or build.calcsTab.mainOutput),
	}
end

-- `json` has the shape of GGG's character API, which PoB's importer reads: name, class, league,
-- level, equipment, guardian, skills, jewels and passives.
function sextant_import(json)
	local char, _, problem = require("dkjson").decode(json)
	if type(char) ~= "table" then
		return { error = "The character could not be read: " .. tostring(problem) }
	end
	__mainObject__.main:SetMode("BUILD", false, "Sextant")
	runCallback("OnFrame")
	local err = promptError()
	if err then
		return { error = err }
	end
	build = __mainObject__.main.modes["BUILD"]
	local importTab = build and build.importTab
	if not importTab or not importTab.ImportPassiveTreeAndJewels or not importTab.ImportItemsAndSkills then
		return { error = "This version of Path of Building cannot import characters this way" }
	end
	-- The last arguments are Path of Building 1's; Path of Building 2 has check boxes instead.
	local ok, why = pcall(function()
		importTab:ImportPassiveTreeAndJewels(char, true)
		importTab:ImportItemsAndSkills(char, true, true, false)
	end)
	if not ok then
		return { error = "Path of Building could not import the character: " .. tostring(why) }
	end
	runCallback("OnFrame")
	err = promptError()
	if err then
		return { error = err }
	end
	local xml = build:SaveDB("code")
	if type(xml) ~= "string" then
		return { error = "Path of Building could not save the character" }
	end
	-- Messages PoB opened, such as gems it does not know, would stay over the next build.
	while main.popups and main.popups[1] do
		main:ClosePopup()
	end
	local loaded = sextant_load(xml)
	loaded.xml = xml
	return loaded
end

function sextant_compare(itemText, slotName)
	if not build or not build.itemsTab then
		return { error = "No build is loaded" }
	end
	local itemsTab = build.itemsTab
	local ok, item = pcall(make, "Item", itemText)
	if not ok or not item or not item.base then
		return { error = "Path of Building could not read the item" .. (ok and "" or (": " .. tostring(item))) }
	end
	-- What pasting an item into the Items tab does before showing it.
	pcall(function()
		itemsTab:CopyAnointsAndEldritchImplicits(item, main.migrateEldritchImplicits, false)
	end)
	if item.NormaliseQuality then
		item:NormaliseQuality()
	end
	item:BuildModList()

	if slotName then
		if not itemsTab.slots[slotName] then
			return { error = "Path of Building has no slot called " .. slotName }
		end
		local fits, valid = pcall(itemsTab.IsItemValidForSlot, itemsTab, item, slotName)
		if not fits or not valid then
			return { error = "The item does not fit " .. slotName }
		end
	end

	local calcs = build.calcsTab
	local calcFunc, base = calcs:GetMiscCalculator()
	local seen, order = { }, { }
	calcs.miscCalculator[1] = function(override, ...)
		local output = calcFunc(override, ...)
		if type(override) == "table" and override.repSlotName and not seen[override.repSlotName] then
			seen[override.repSlotName] = output
			order[#order + 1] = override.repSlotName
		end
		return output
	end
	-- The order PoB lists the slots in: the order it adds their comparisons to the tooltip.
	local shown = { }
	local addCompares = build.AddStatComparesToTooltip
	local ownCompares = rawget(build, "AddStatComparesToTooltip")
	build.AddStatComparesToTooltip = function(self, tip, baseOutput, compareOutput, ...)
		shown[#shown + 1] = compareOutput
		return addCompares(self, tip, baseOutput, compareOutput, ...)
	end
	local onlySlot = main.slotOnlyTooltips
	if slotName then
		main.slotOnlyTooltips = true
	end
	local tooltip = make("Tooltip")
	local tipOk, tipErr = pcall(itemsTab.AddItemTooltip, itemsTab, tooltip, item, slotName and itemsTab.slots[slotName] or nil)
	calcs.miscCalculator[1] = calcFunc
	build.AddStatComparesToTooltip = ownCompares
	main.slotOnlyTooltips = onlySlot
	if not tipOk then
		return { error = "Path of Building failed to compare the item: " .. tostring(tipErr) }
	end
	if slotName and not seen[slotName] then
		return { error = "Path of Building did not compare the item in " .. slotName }
	end

	local listed, ranked = { }, { }
	for _, output in ipairs(shown) do
		for _, name in ipairs(order) do
			if seen[name] == output and not listed[name] then
				listed[name] = true
				ranked[#ranked + 1] = name
			end
		end
	end
	for _, name in ipairs(order) do
		if not listed[name] then
			ranked[#ranked + 1] = name
		end
	end
	local slots = { }
	for _, name in ipairs(ranked) do
		local slot = itemsTab.slots[name]
		local selId = slot and slot.selItemId or 0
		local current = selId ~= 0 and itemsTab.items[selId] or nil
		slots[#slots + 1] = {
			slot = name,
			label = slot and slot.label or name,
			replaces = current and current.name or nil,
			after = pick(seen[name]),
		}
	end
	return {
		name = item.name,
		before = pick(base),
		slots = slots,
	}
end
