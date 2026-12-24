-- Compare each change with a clean draft. Never combine the mutations.
local config = require("./usage_config")
test("Nia theme usage probe", function()
	local app = mount()
	local function read(kind, glass, key, color)
		app:set_state("args", { kind = kind, glass = glass, key = key, color = color })
		app:command("apply")
		app:frames(3)
		app:command("scope")
		app:frames(2)
		app:command("read")
		app:frames(1)
		expect(app:error()).to_be_nil()
		return app:state("results")
	end
	for _, kind in { "light", "dark" } do
		for _, glass in { false, true } do
			local mode = kind .. (if glass then ".glass" else ".solid")
			local original = read(kind, glass, "original", "")
			local base = read(kind, glass, "unmodified", "")
			local changes = {}
			for _, key in config.keys do
				for _, color in config.colors do
					local current = read(kind, glass, key, color)
					for name, value in base do
						if current[name] ~= value then
							changes[name] = changes[name] or {}
							changes[name][key] = true
						end
					end
				end
			end
			for name, value in original do
				local changed = {}
				for _, key in config.keys do
					if changes[name] and changes[name][key] then table.insert(changed, key) end
				end
				print(table.concat({ "NIA", mode, name, value, tostring(base[name]), table.concat(changed, ",") }, "|"))
			end
		end
	end
end)
