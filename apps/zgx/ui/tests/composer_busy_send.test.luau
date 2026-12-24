-- The default comes from Settings. A menu choice applies only to the current draft.

local function chat(): any
	local app = mount("chat_fixture.luau")
	app:resize(1000, 800)
	app:set_state("settings_busy_send", "steer")
	app:command("go_s2")
	app:frames(20)
	return app
end

-- A turn running, and a draft to send with it (with a draft, the send
-- button is there: without one, the stop button takes its place).
local function working(): any
	local app = chat()
	app:command("delegating")
	app:frames(20)
	app:type('role:textbox "Message"', "hello")
	app:frames(20)
	return app
end

local function shown(app: any, id: string): boolean
	return app:has(id) and not app:tree(id):find("hidden", 1, true)
end

local function menu(app: any)
	app:click("#composer-busy-trigger")
	app:frames(12)
end

test("interaction: hovering only explains the send action, the menu contains commands", function()
	local app = working()
	app:hover('role:button "Send now"')
	app:frames(35)
	expect(shown(app, "#composer-busy-steer")).to_be(false)
	menu(app)
	expect(app:has('role:menuitem "Send this message now"')).to_be(true)
	expect(app:has('role:menuitem "Queue this message"')).to_be(true)
	app:key("Escape")
	app:frames(12)
	expect(shown(app, "#composer-busy-queue")).to_be(false)
	expect(app:state("calls"):find("send:", 1, true) == nil).to_be(true)
	expect(app:tree('role:textbox "Message"')).to_contain("hello")
end)

test("interaction: a pick sends the draft in the way picked only once", function()
	local app = working()
	menu(app)
	app:click("#composer-busy-queue")
	app:frames(24)
	expect(app:state("calls")).to_contain("send:s2:hello,busy:queue")
	expect(app:state("settings_busy_send")).to_be("steer")
	app:type('role:textbox "Message"', "more")
	app:frames(12)
	app:click('role:button "Send now"')
	app:frames(12)
	expect(app:state("calls")).to_contain("send:s2:more,busy:steer")
end)

test("interaction: the send menu closes when the turn ends", function()
	local app = working()
	menu(app)
	expect(shown(app, "#composer-busy-queue")).to_be(true)
	app:command("delegating_done")
	app:frames(24)
	expect(shown(app, "#composer-busy-queue")).to_be(false)
	expect(shown(app, "#composer-busy-trigger")).to_be(false)
	app:click('role:button "Send message"')
	app:frames(8)
	expect(app:state("calls")).to_contain("send:s2:hello")
end)

test("interaction: queue-only agents and attachments never promise a steer", function()
	for _, cmd in { "queue_only", "drop_three_pictures" } do
		local app = working()
		app:command(cmd)
		app:frames(15)
		expect(shown(app, "#composer-busy-trigger")).to_be(false)
		app:click('role:button "Queue"')
		app:frames(12)
		expect(app:state("calls")).to_contain("busy:queue")
		expect(app:state("settings_busy_send")).to_be("steer")
	end
end)

test("interaction: use the send menu by keyboard in a narrow window", function()
	local app = working()
	app:resize(760, 500)
	app:set_state("settings_busy_send", "queue")
	app:frames(15)
	for _ = 1, 32 do
		app:key("Tab")
		app:frames(2)
		if app:tree("#composer-busy-trigger"):find("focused", 1, true) then
			break
		end
	end
	expect(app:tree("#composer-busy-trigger")).to_contain("focused")
	app:key("Enter")
	app:frames(10)
	expect(shown(app, "#composer-busy-queue")).to_be(true)
	app:key("ArrowDown")
	app:key("Home")
	app:key("Enter")
	app:frames(14)
	expect(app:state("calls")).to_contain("send:s2:hello,busy:steer")
	expect(app:state("settings_busy_send")).to_be("queue")
	app:set_state("settings_busy_send", "steer")
end)

test("interaction: the bilingual menu keeps its inset, gaps and primary button position", function()
	for _, lang in { "en", "zh-Hans" } do
		local app = working()
		app:resize(760, 500)
		app:set_state("settings_language", lang)
		app:frames(18)
		local function box(id: string): (number, number, number, number)
			local line = app:tree(id):match("[^\n]+")
			local x, y, w, h = line:match("(%-?%d+),(%-?%d+) (%d+)x(%d+)")
			return tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number
		end
		local primary = if lang == "en" then 'role:button "Send now"' else 'role:button "立即发送"'
		local px = box(primary)
		menu(app)
		local x, y, w, h = box("#composer-busy")
		local a, b, c, d = box("#composer-busy-steer")
		local _, last, _, tall = box("#composer-busy-queue")
		expect(app:tree("#composer-busy-queue")).to_contain(if lang == "en" then "Queue this message" else "本条排队发送")
		expect(last - b - d).to_be(2)
		expect(a - x).to_be(5)
		expect(w - c).to_be(10)
		expect(y + h - last - tall).to_be(5)
		expect(last + tall <= 500).to_be(true)
		app:key("Escape")
		app:frames(8)
		expect((box(primary))).to_be(px)
		expect(app:error()).to_be_nil()
		app:set_state("settings_language", "system")
	end
end)
