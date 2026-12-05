-- The composer of an existing chat: where it works and the branch it runs
-- on are fixed, and said rather than picked.

ui.theme.strict("warn")
local ds = require("@ds")
local Composer = require("@ds/composer")
ds.setup()

local HARNESSES: { ds.Harness } = { { id = "claude", label = "Claude", mark = "claude" } }
local MODELS: { ds.Model } = { { value = "sonnet", label = "Sonnet", harness = "claude" } }

return ui.column {
	w_full = true,
	h_full = true,
	bg = ui.raw("#0d0d0d", "the fixture's ground, so a snapshot shows the chips"),
	p = "$space.4",
	justify = "end",
	ds.Composer {
		value = ui.state("ctx_fixed_draft", ""),
		model = ui.state("ctx_fixed_model", "sonnet" :: string?),
		effort = ui.state("ctx_fixed_effort", "medium" :: string?),
		harnesses = HARNESSES,
		models = MODELS,
		access = ui.state("ctx_fixed_access", "supervised" :: string?),
		branch = ui.state("ctx_fixed_branch", "nia/composer-hook-false" :: string?),
		branch_fixed = function(): Composer.Fixed
			return {
				device = "here",
				name = "nia/composer-hook-false",
				worktree = true,
				project = "Atlas",
				hue = "violet",
			}
		end,
		toolbar_id = "composer-footer",
	},
}
