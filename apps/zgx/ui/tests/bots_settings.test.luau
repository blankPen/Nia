-- One Bot's own settings, in its chat's panel as a tab that is always there
-- (ui/screens/bots/settings_tab.luau), in Orca's shape: the Bot's card, then
-- the groups down one column — the agent it thinks with, its plan, the
-- tickets it keeps, its soul and memory, what it may reach, and taking it
-- away.

local function open_tab(): any
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	return app
end

test("bots: the groups run down one column", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Frontdesk & worker")
	expect(tree).to_contain("Channels & notifications")
	expect(tree).to_contain("Items")
	expect(tree).to_contain("Prompt files")
	expect(tree).to_contain("Access")
	expect(tree).to_contain("Automatic execution")
end)

test("bots: the agent's own rows show the native frontdesk and ticket worker", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Anthropic · claude-sonnet-4-5")
	expect(tree).to_contain("Bot's default agent")
	expect(tree).to_contain("This Mac")
	expect(tree).to_contain("Automatic execution")
	expect(app:has('text "Slim Claude Code"')).to_be(false)
	expect(app:has('text "Switch-chat prompt at"')).to_be(false)
end)

test("bots: ticket worker models save without touching the frontdesk", function()
	local app = open_tab()
	app:click('role:button "Worker settings"')
	app:frames(10)
	expect(app:tree()).to_contain("Issue worker")
	expect(app:has('text "Slim Claude Code"')).to_be(false)
	app:click('role:button "Worker agent"')
	app:frames(10)
	app:click("#select-option-5")
	app:frames(10)
	app:fill('role:textbox "Worker model"', "provider/deep")
	app:click('role:dialog >> role:button "Save"')
	app:frames(10)
	local saved = app:state("fixture_saved_runtime")
	expect(saved.policy.runtime.worker.harness).to_be("pi")
	expect(saved.policy.runtime.worker.model).to_be("provider/deep")
	expect(saved.policy.runtime.frontdesk.kind).to_be("native")
	expect(saved.harness).to_be_nil()
	expect(saved.model).to_be_nil()
	app:click('role:button "Worker settings"')
	app:frames(10)
	expect(app:state("bots_tab_worker_model")).to_be("provider/deep")
	app:click('role:button "Worker agent"')
	app:frames(10)
	app:click("#select-option-1")
	app:frames(10)
	app:click('role:dialog >> role:button "Save"')
	app:frames(10)
	expect(app:state("fixture_saved_runtime").policy.runtime.worker).to_be_nil()
	expect(app:error()).to_be_nil()
end)

test("bots: the ticket and memory rows are there", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Issues at once")
	expect(tree).to_contain("12 lines in 2 files")
end)

test("bots: a channel can be configured from settings", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 2200)
	app:frames(30)
	app:click('role:button "Add channel"')
	app:frames(10)
	expect(app:has('role:dialog >> "Configure channel"')).to_be(true)
	app:fill('role:textbox "Group chat ID (optional)"', "oc_demo")
	app:fill('role:textbox "App ID"', "cli_demo")
	app:fill('role:textbox "App secret"', "secret_demo")
	expect(app:tree()).to_contain("Built-in Lark CLI 1.0.101 is ready")
	expect(app:tree()).to_contain("Send progress updates")
	expect(app:tree()).to_contain("Send delivery updates")
	app:click('role:dialog >> role:button "Save and enable"')
	app:frames(20)
	local saved = app:state("fixture_saved_channels")
	expect(saved[1].channel).to_be("feishu")
	expect(saved[1].tenantId).to_be("")
	expect(saved[1].conversationId).to_be("oc_demo")
	expect(saved[1].appId).to_be("cli_demo")
	expect(saved[1].appSecret).to_be("secret_demo")
end)

test("bots: editing shows stored defaults and keeps the channel paused", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1600)
	app:frames(30)
	local stored = {
		{
			id = "feishu-direct",
			botId = "bot_01",
			channel = "feishu",
			tenantId = "",
			conversationId = "oc_team",
			appId = "cli_saved",
			credentialsConfigured = true,
			mode = "all",
			enabled = false,
			allowedUsers = { "ou_1", "ou_2" },
			adminUsers = { "ou_admin" },
			defaultProject = "relay",
			defaultBranch = "release",
			notifyProgress = false,
			notifyDelivery = true,
		},
	}
	app:set_state("fixture_saved_channels", stored)
	app:set_state("bots_tab_channels", stored)
	app:frames(20)
	expect(app:tree()).to_contain("Disabled")
	app:click('role:button "Edit channel"')
	app:frames(20)
	expect(app:state("bots_tab_channel_project")).to_be("relay")
	expect(app:state("bots_tab_channel_branch")).to_be("release")
	expect(app:state("bots_tab_channel_users")).to_be("ou_1, ou_2")
	expect(app:state("bots_tab_channel_admins")).to_be("ou_admin")
	expect(app:state("bots_tab_channel_progress")).to_be(false)
	expect(app:tree()).to_contain("Admin users")
	app:click('role:dialog >> role:button "Save"')
	app:frames(20)
	local saved = app:state("fixture_saved_channels")
	expect(saved[1].enabled).to_be(false)
	expect(saved[1].defaultProject).to_be("relay")
	expect(saved[1].defaultBranch).to_be("release")
	expect(saved[1].adminUsers[1]).to_be("ou_admin")
	expect(app:error()).to_be_nil()
end)

test("bots: a channel can be disabled, enabled, and deleted", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1600)
	app:frames(30)
	local stored = {
		{
			id = "feishu-direct",
			botId = "bot_01",
			channel = "feishu",
			conversationId = "",
			appId = "cli_saved",
			credentialsConfigured = true,
			mode = "mention",
			enabled = true,
			allowedUsers = {},
			adminUsers = {},
			notifyProgress = true,
			notifyDelivery = true,
		},
	}
	app:set_state("fixture_saved_channels", stored)
	app:set_state("bots_tab_channels", stored)
	app:frames(20)
	app:click('role:button "Disable"')
	app:frames(20)
	expect(app:state("fixture_saved_channels")[1].enabled).to_be(false)
	expect(app:tree()).to_contain("Disabled")
	app:click('role:button "Enable"')
	app:frames(20)
	expect(app:state("fixture_saved_channels")[1].enabled).to_be(true)
	app:click('role:button "Delete channel"')
	app:frames(20)
	expect(#app:state("fixture_saved_channels")).to_be(0)
	expect(app:tree()).to_contain("No channels connected")
	expect(app:error()).to_be_nil()
end)

test("bots: taking it away is at the bottom", function()
	local app = open_tab()
	local tree = app:tree()
	expect(tree).to_contain("Delete this Bot")
end)

-- Taking it away asks once, and the ask's confirm works: the dialog's
-- confirm was given a state where it wanted a way of asking, and calling a
-- state as a function blew up on the click.

test("bots: the delete asks once, and its confirm goes through", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1800)
	app:frames(30)
	app:click('role:button "Delete this Bot"')
	app:frames(20)
	expect(app:has('role:dialog >> "Delete this Bot?"')).to_be(true)
	app:click('role:dialog >> role:button "Delete"')
	app:frames(20)
	expect(app:error()).to_be_nil()
end)

-- The panel at its least width (the right pane never narrows past 360), where
-- Orca's card and rows still have to hold: face and name on one line, each
-- control on its row's line instead of folded under the words, and the soul
-- editor inset from the panel's edges.

local function place(app: any, needle: string, after_y: number): (number, number, number, number)
	for line in app:tree():gmatch("[^\n]+") do
		local x, y, w, h = line:match(" (%-?%d+),(%-?%d+) (%d+)x(%d+)$")
		if x and (tonumber(y) :: number) >= after_y and line:find(needle, 1, true) then
			return tonumber(x) :: number, tonumber(y) :: number, tonumber(w) :: number, tonumber(h) :: number
		end
	end
	error(`no "{needle}" in the tree`)
end

local function middle(app: any, needle: string, after_y: number): number
	local _, y, _, h = place(app, needle, after_y)
	return y + h / 2
end

test("bots: at its least width the card and its rows hold", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(360, 900)
	app:frames(30)

	-- (Its face and its name stand on one line, and the name stays one line.)
	local face = middle(app, " img ", 0)
	local name_x, name_y, name_w, name_h = place(app, '"Repo keeper"', 0)
	expect(math.abs(face - (name_y + name_h / 2)) <= 3).to_be(true)
	expect(name_h < 30).to_be(true)
	expect(name_x + name_w <= 360).to_be(true)

	-- (Each row's control is on its name's line — nothing folded under it.)
	for _, row in ipairs {
		{ 'button "Configure"', 'text "Frontdesk"', 320 },
		{ 'button "Worker settings"', 'text "Issue worker"', 400 },
		{ 'button "Permission"', 'text "Permission"', 300 },
		{ 'button "Issues at once"', 'text "Issues at once"', 500 },
	} do
		local control_x, control_y, control_w, _ = place(app, row[1], row[3])
		local _, said_y, _, said_h = place(app, row[2], row[3])
		-- (It starts on its name's line rather than under the words.)
		expect(control_y < said_y + said_h).to_be(true)
		expect(control_x + control_w <= 344).to_be(true)
	end

	-- (Each prompt file's button sits inside the panel, on its file's row.)
	app:scroll("#bots-settings-scroll", 460)
	app:frames(5)
	for _, row in ipairs {
		{ "#bots-open-heartbeat", '"HEARTBEAT.md"' },
		{ "#bots-open-soul", '"SOUL.md"' },
	} do
		local control_x, _, control_w, _ = place(app, row[1], 0)
		expect(control_x >= 24 and control_x + control_w <= 344).to_be(true)
	end
	-- (No markdown editor lives in the settings page any more.)
	expect(app:has("textbox")).to_be(false)
end)

-- The prompt files are not edited in the settings page: each row's button
-- opens its file in the panel's file manager (the files tab), which shows
-- and saves it; the read and write of SOUL.md go on as before.

test("bots: each prompt file's button opens it in the file manager", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 2200)
	app:frames(30)
	local tree = app:tree()
	for _, name in ipairs { "HEARTBEAT.md", "SOUL.md", "MEMORY.md", "AGENTS.md", "worker.md" } do
		expect(tree).to_contain(name)
	end
	-- (No editor inside the page: the files tab edits the file.)
	expect(app:has("textbox")).to_be(false)
	for _, pair in ipairs {
		{ "#bots-open-heartbeat", "HEARTBEAT.md" },
		{ "#bots-open-soul", "SOUL.md" },
		{ "#bots-open-memory", "MEMORY.md" },
		{ "#bots-open-agents", "AGENTS.md" },
		{ "#bots-open-worker", "worker.md" },
	} do
		app:click(pair[1])
		app:frames(5)
		expect(app:state("fixture_opened_file")).to_be(pair[2])
	end
	expect(app:error()).to_be_nil()
end)

-- SOUL.md's read and write are untouched: the page still sends the text
-- GetBot gave it when saving anything else.

test("bots: saving sends SOUL.md as GetBot gave it", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 2200)
	app:frames(30)
	app:click('role:switch "Heartbeat"')
	app:frames(20)
	expect(app:state("fixture_saved_soul")).to_be("Keeps the relay's tests green.")
	expect(app:error()).to_be_nil()
end)

test("bots: heartbeat history opens the dedicated chat from settings", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1500)
	app:frames(30)
	app:click('#bots-heartbeat-history')
	app:frames(10)
	expect(app:state("fixture_opened_heartbeat")).to_be("heartbeat-chat")
	expect(app:error()).to_be_nil()
end)

-- The line under a row's name has the room the control beside it leaves: it
-- is laid out in that room rather than at its own length, where it ran on
-- under the control and was cut through the middle of a line.

test("bots: a row's line under its name keeps out of its control's way", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(360, 900)
	app:frames(30)

	for _, row in ipairs {
		{ 'button "Issues at once"', "How many issues it may run together", 500 },
		{ 'button "Configure"', "Anthropic · claude-sonnet-4-5", 320 },
	} do
		local control_x = place(app, row[1], row[3])
		local said_x, _, said_w, said_h = place(app, row[2], row[3])
		-- (Its words end where the control begins, inside the panel.)
		expect(said_x + said_w <= control_x).to_be(true)
		expect(said_x >= 0 and said_x + said_w <= 360).to_be(true)
		expect(said_h > 0).to_be(true)
	end
end)

test("bots: a built-in animated avatar is chosen from the dialog", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(420, 900)
	app:frames(30)
	app:click("#bots-settings-avatar")
	app:frames(10)
	expect(app:tree():find("Orbit", 1, true) ~= nil).to_be(true)
	app:click('role:button "Orbit"')
	app:frames(30)
	-- (The Bot took the preset.)
	expect(app:state("fixture_saved_avatar")).to_be("preset:orbit")
end)

test("bots: the avatar is changed from the face at the top, and no avatar row sits below", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	expect(app:has("#bots-settings-avatar")).to_be(true)
	expect(app:tree():find("Its picture beside its name and in its chat.", 1, true)).to_be(nil)
	expect(app:has('role:button "Change"')).to_be(false)
end)

test("bots: the name beside the face is edited in place and saved", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	expect(app:has("#bots-settings-name-edit")).to_be(true)
	app:click("#bots-settings-name-edit")
	app:frames(10)
	expect(app:has('role:textbox "Bot name"')).to_be(true)
	app:fill('role:textbox "Bot name"', "  Docs keeper  ")
	app:frames(5)
	app:click("#bots-settings-name-save")
	app:frames(30)
	expect(app:state("fixture_saved_name")).to_be("Docs keeper")
	expect(app:tree()).to_contain("Docs keeper")
	expect(app:has('role:textbox "Bot name"')).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("bots: Escape cancels a name edit and leaves the name as it was", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:click("#bots-settings-name-edit")
	app:frames(10)
	app:fill('role:textbox "Bot name"', "Someone else")
	app:frames(5)
	app:key("Escape")
	app:frames(10)
	expect(app:state("fixture_saved_name")).to_be("Repo keeper")
	expect(app:tree()).to_contain("Repo keeper")
	expect(app:has('role:textbox "Bot name"')).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("bots: the default face is the cute character, white on dark and black on light", function()
	local app = open_tab()
	expect(app:state("fixture_default_faces").dark).to_be("assets/bots/default_cute_white.png")
	expect(app:state("fixture_default_faces").light).to_be("assets/bots/default_cute_black.png")
end)

test("bots: a Bot can go back to the default face", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(420, 900)
	app:frames(30)
	app:click("#bots-settings-avatar")
	app:frames(10)
	app:click('role:button "Orbit"')
	app:frames(30)
	expect(app:state("fixture_saved_avatar")).to_be("preset:orbit")
	app:click("#bots-settings-avatar")
	app:frames(10)
	app:click('role:button "Use the default"')
	app:frames(30)
	expect(app:state("fixture_saved_avatar")).to_be("")
end)

-- The projects a Bot may work in: each shows its base branch (and says when
-- the saved branch is not in the repository), and can be changed to a branch
-- the repository has or typed by hand. Saving sends the whole binding list.

-- The first button with this word, by its node (two projects each have one).
local function first_button(app: any, text: string): string
	for line in app:tree():gmatch("[^\n]+") do
		local id = line:match('@(%d+) button "' .. text .. '"')
		if id then
			return "@" .. id
		end
	end
	error(`no button "{text}" in the tree`)
end

test("bots: a project's base branch is shown, and a missing one is flagged", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	local tree = app:tree()
	expect(tree).to_contain("Projects")
	expect(tree).to_contain("relay")
	expect(tree).to_contain("main (not in repository)")
	expect(tree).to_contain("docs")
end)

test("bots: a project's base branch uses one input", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	app:click(first_button(app, "Edit branch"))
	app:frames(10)
	expect(app:tree():find("Repository branches: master、release", 1, true)).to_be(nil)
	app:fill('role:textbox "Base branch"', "master")
	app:frames(10)
	app:click('role:button "Save"')
	app:frames(30)
	local saved = app:state("fixture_saved_projects")
	expect(saved[1].baseBranch).to_be("master")
	expect(app:tree()).to_contain("master")
end)

test("bots: a project's base branch can be typed by hand", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	app:click(first_button(app, "Edit branch"))
	app:frames(10)
	app:fill('role:textbox "Base branch"', "release")
	app:frames(10)
	app:click('role:button "Save"')
	app:frames(30)
	local saved = app:state("fixture_saved_projects")
	expect(saved[1].baseBranch).to_be("release")
end)

test("bots: a project can be removed from the Bot's list", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1200)
	app:frames(30)
	expect(app:tree()).to_contain("main (not in repository)")
	expect(app:tree()).to_contain("/Users/ada/docs")
	-- Removing the bound project drops its alias/base-branch mapping and
	-- hides the space from this Bot's list.
	app:click(first_button(app, "Remove"))
	app:frames(30)
	expect(#app:state("fixture_saved_projects")).to_be(0)
	expect(app:state("fixture_hidden_projects")[1]).to_be("space_01")
	expect((app:tree()):find("main (not in repository)", 1, true)).to_be(nil)
	-- A project that was never bound can be removed the same way.
	app:click(first_button(app, "Remove"))
	app:frames(30)
	expect((app:tree()):find("/Users/ada/docs", 1, true)).to_be(nil)
	expect(#app:state("fixture_hidden_projects")).to_be(2)
end)

test("bots: native frontdesk picks a locally detected provider", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1700)
	app:frames(30)
	app:click('role:button "Configure"')
	app:frames(20)
	expect(app:tree()).to_contain("Native frontdesk")
	expect(app:tree()).to_contain("Claude Code (settings.json)")
	expect(app:tree()).to_contain("key ••••1234")
	expect(app:tree()).to_contain("Magpie gateway")
	expect(app:tree()).to_contain("no key")
	app:click('role:dialog >> role:button "Use"[1]')
	app:frames(20)
	local applied = app:state("fixture_saved_native")
	expect(applied.candidateId).to_be("prov_aaaa1111")
	expect(applied.frontdesk.kind).to_be("native")
	expect(applied.frontdesk.provider).to_be("anthropic")
	expect(applied.frontdesk.model).to_be("claude-sonnet-4-5")
	expect(applied.frontdesk.credential).to_be("frontdesk-aaaa1111")
	expect(app:tree()).to_contain("Anthropic · claude-sonnet-4-5")
	expect(app:error()).to_be_nil()
end)

test("bots: native frontdesk usage and cost are shown", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1700)
	app:frames(30)
	app:click('role:button "View usage"')
	app:frames(20)
	local tree = app:tree()
	expect(tree).to_contain("Usage & cost")
	expect(tree).to_contain("claude-sonnet-4-5")
	expect(tree).to_contain("P50 420ms · P95 760ms")
	expect(tree).to_contain("Some models have no local price")
	expect(app:error()).to_be_nil()
end)

test("bots: report policy controls are configurable", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1700)
	app:frames(30)
	app:click('role:button "Reports"')
	app:frames(20)
	local tree = app:tree()
	expect(tree).to_contain("Silent progress")
	expect(tree).to_contain("Wake when done")
	expect(tree).to_contain("Merge window")
	expect(app:error()).to_be_nil()
end)

test("bots: heartbeat can be switched on, configured, and kept across saves", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1700)
	app:frames(30)
	expect(app:tree()).to_contain("Heartbeat")
	expect(app:tree()).to_contain("Off")
	app:click('role:switch "Heartbeat"')
	app:frames(20)
	local saved = app:state("fixture_saved_runtime")
	expect(saved.policy.heartbeat.enabled).to_be(true)
	expect(saved.policy.heartbeat.intervalMs).to_be(1800000)
	expect(saved.policy.heartbeat.quietStartHour).to_be(22)
	expect(saved.policy.heartbeat.quietEndHour).to_be(8)
	expect(saved.policy.heartbeat.maxRunsPerHour).to_be(4)
	expect(saved.policy.heartbeat.dailyTokenBudget).to_be(200000)
	expect(saved.policy.heartbeat.minIntervalAfterUserMs).to_be(300000)
	expect(saved.policy.heartbeat.maxSuggestions).to_be(3)
	expect(saved.policy.heartbeat.suggestionDedupeDays).to_be(7)
	expect(saved.policy.contextRotatePercent).to_be(75)
	expect(saved.policy.reportPolicy.progressQuietMs).to_be(120000)
	expect(saved.policy.reportPolicy.notifyProgress).to_be(true)
	expect(saved.policy.reportPolicy.notifyDelivery).to_be(false)
	app:click('role:button "Configure heartbeat"')
	app:frames(20)
	local dialog = app:tree("role:dialog")
	expect(dialog).to_contain("Heartbeat settings")
	expect(dialog).to_contain("Interval")
	expect(dialog).to_contain("Quiet starts")
	expect(dialog).to_contain("Quiet ends")
	expect(dialog).to_contain("Runs per hour")
	expect(dialog).to_contain("Daily token budget")
	expect(dialog).to_contain("Wait after user activity")
	expect(dialog).to_contain("Pending suggestion limit")
	expect(dialog).to_contain("Suggestion dedupe")
	app:click('#hb-interval >> role:button "Increase"')
	app:click('#hb-quiet-start >> role:button "Decrease"')
	app:click('#hb-max-runs >> role:button "Increase"')
	app:click('#hb-dedupe-days >> role:button "Increase"')
	app:click('role:dialog >> role:button "Save"')
	app:frames(20)
	saved = app:state("fixture_saved_runtime")
	expect(saved.policy.heartbeat.enabled).to_be(true)
	expect(saved.policy.heartbeat.intervalMs).to_be(2100000)
	expect(saved.policy.heartbeat.quietStartHour).to_be(21)
	expect(saved.policy.heartbeat.quietEndHour).to_be(8)
	expect(saved.policy.heartbeat.maxRunsPerHour).to_be(5)
	expect(saved.policy.heartbeat.dailyTokenBudget).to_be(200000)
	expect(saved.policy.heartbeat.minIntervalAfterUserMs).to_be(300000)
	expect(saved.policy.heartbeat.maxSuggestions).to_be(3)
	expect(saved.policy.heartbeat.suggestionDedupeDays).to_be(8)
	-- Saving another setting must not reset the heartbeat.
	app:click('role:button "Worker settings"')
	app:frames(10)
	app:click('role:dialog >> role:button "Save"')
	app:frames(10)
	saved = app:state("fixture_saved_runtime")
	expect(saved.policy.heartbeat.enabled).to_be(true)
	expect(saved.policy.heartbeat.intervalMs).to_be(2100000)
	expect(saved.policy.heartbeat.quietStartHour).to_be(21)
	expect(saved.policy.heartbeat.maxRunsPerHour).to_be(5)
	expect(saved.policy.heartbeat.suggestionDedupeDays).to_be(8)
	expect(saved.policy.reportPolicy.notifyDelivery).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("bots: memory can be reviewed, consolidated, and forgotten", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1700)
	app:frames(30)
	app:click('role:button "Manage"')
	app:frames(20)
	local tree = app:tree()
	expect(tree).to_contain("Run cargo test")
	expect(tree).to_contain("Pending candidates")
	expect(tree).to_contain("Fix tests")
	expect(app:error()).to_be_nil()
	app:click('role:dialog >> role:button "Accept"')
	app:frames(20)
	expect(app:error()).to_be_nil()
	app:click('role:dialog >> role:button "Consolidate now"')
	app:frames(20)
	expect(app:tree()).to_contain("Archived 1 duplicates")
	app:click('role:dialog >> role:button "Forget"[1]')
	app:frames(20)
	expect(#app:state("fixture_saved_memory")).to_be(1)
	expect(app:error()).to_be_nil()
end)

test("bots: auto-merging PRs is one switch saved on the Bot's policy", function()
	local app = mount("bots_tab_fixture.luau")
	app:resize(1200, 1800)
	app:frames(30)
	expect(app:state("bots_tab_auto_merge")).to_be(false)
	app:click('role:switch "Allow auto-merging PRs"')
	app:frames(20)
	expect(app:state("bots_tab_auto_merge")).to_be(true)
	expect(app:state("fixture_saved_runtime").policy.autoMergePr).to_be(true)
	app:click('role:switch "Allow auto-merging PRs"')
	app:frames(20)
	expect(app:state("fixture_saved_runtime").policy.autoMergePr).to_be(false)
	expect(app:error()).to_be_nil()
end)
