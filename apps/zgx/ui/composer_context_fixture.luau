-- The composer's context controls, for the screenshots: the workspace chip
-- and its menu, the access mode's chip and its panel, the branch chip and
-- its list, and the project's list.
--
-- The row on top picks the project (or none), so the strip can be seen with
-- and without one: with none, the branch and the checkout are not there.

ui.theme.strict("warn")
local ds = require("@ds")
local Composer = require("@ds/composer")
local Dropdown = require("@ds/dropdown")
ds.setup()

local HARNESSES: { ds.Harness } = { { id = "claude", label = "Claude", mark = "claude" } }
local MODELS: { ds.Model } = { { value = "sonnet", label = "Sonnet", harness = "claude" } }
local PROJECTS: { Composer.Project } = {
	{ value = "atlas", label = "Atlas", hue = "violet" },
	{ value = "borealis", label = "Borealis", hue = "blue" },
	{ value = "none", label = "No project" },
}
local DEVICES: { Composer.Device } = {
	{ value = "here", label = "This Mac", you = true },
	{ value = "far", label = "The Server", offline = true },
}
local BRANCHES: { Dropdown.Item } = {
	{ value = "main", label = "main" },
	{ value = "nia/composer-hook-false", label = "nia/composer-hook-false" },
	{ value = "feat/nested/branch", label = "feat/nested/branch" },
}

local project = ui.state("ctx_project", "atlas" :: string?)
local checkout = ui.state("ctx_checkout", "local" :: string?)

return ui.column {
	w_full = true,
	h_full = true,
	bg = ui.raw("#0d0d0d", "the fixture's ground, so a snapshot shows the chips"),
	p = "$space.4",
	gap = "$space.3",
	ui.row {
		gap = "$space.2",
		ui.button {
			label = "有项目",
			on_click = function()
				project:set("atlas")
			end,
		},
		ui.button {
			label = "无项目",
			on_click = function()
				project:set("none")
			end,
		},
		ui.button {
			label = "项目未选",
			on_click = function()
				project:set(nil)
			end,
		},
	},
	ui.div { grow = 1 },
	ds.Composer {
		value = ui.state("ctx_draft", ""),
		model = ui.state("ctx_model", "sonnet" :: string?),
		effort = ui.state("ctx_effort", "medium" :: string?),
		harnesses = HARNESSES,
		models = MODELS,
		device = ui.state("ctx_device", "here" :: string?),
		devices = DEVICES,
		project = project,
		projects = PROJECTS,
		checkout = checkout,
		access = ui.state("ctx_access", "supervised" :: string?),
		access_auto = function(): boolean
			return true
		end,
		plan = ui.state("ctx_plan", false),
		branch = ui.state("ctx_branch", "main" :: string?),
		branches = BRANCHES,
		toolbar_id = "composer-footer",
	},
}
