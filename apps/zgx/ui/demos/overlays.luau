-- Dialogs and sheets.

local dialog = require("@ds/dialog")
local Button = require("@ds/button")
local TextField = require("@ds/text_field")
local TextArea = require("@ds/text_area")
local Select = require("@ds/select")
local Checkbox = require("@ds/checkbox")
local ds = require("@ds")
local kit = require("@demos/kit")

local ask = ui.state("ov_ask", false)
local discard = ui.state("ov_discard", false)
local delete = ui.state("ov_delete", false)
local sheet = ui.state("ov_sheet", false)
local bottom = ui.state("ov_bottom", false)
local name = ui.state("ov_name", "")
local title = ui.state("ov_title", "Design system primitives")
local body = ui.state("ov_body", "")
local base = ui.state("ov_base", "main")
local draft = ui.state("ov_draft", false)
-- A form dialog with sections, a two-column row, a field error and the
-- form's own refusal, opened clean or already refused.
local target = ui.state("ov_target", false)
local target_bad = ui.state("ov_target_bad", false)
local refused = ui.state("ov_refused", "")
local target_name = ui.state("ov_target_name", "Production")
local target_region = ui.state("ov_target_region", "eu")
local target_host = ui.state("ov_target_host", "releases.example.com")
local target_token = ui.state("ov_target_token", "")
local target_signed = ui.state("ov_target_signed", true)
local function open_target(bad: boolean)
	target_bad:set(bad)
	refused:set(if bad then "The host isn't reachable from this Mac. Check the address, then try again." else "")
	target:set(true)
end

return {
	id = "overlays",
	title = "Dialog and sheet",
	about = "Panels that hold the window until answered: focus stays in them, Escape or a click outside closes them, and focus goes back where it was. A destructive confirm is red and starts on Cancel; one can ask for a word to be typed first.",
	demo = function()
		return kit.page(
			kit.block(
				"DIALOGS",
				kit.row(
					Button { "Rename", tone = "secondary", on_click = ui.set(ask, true) },
					Button { "Discard changes", tone = "secondary", on_click = ui.set(discard, true) },
					Button { "Delete branch", tone = "danger", on_click = ui.set(delete, true) }
				)
			),
			kit.block(
				"FORM DIALOGS",
				kit.row(
					Button { "Add a deployment target", tone = "secondary", on_click = function() open_target(false) end },
					Button { "Deployment target, refused", tone = "secondary", on_click = function() open_target(true) end }
				)
			),
			kit.block(
				"SHEETS",
				kit.row(
					Button { "New pull request", tone = "secondary", on_click = ui.set(sheet, true) },
					Button { "From the foot", tone = "ghost", on_click = ui.set(bottom, true) }
				)
			),
			dialog.Dialog {
				open = ask,
				title = "Rename the chat",
				confirm = { label = "Rename" },
				ds.Form {
					TextField { value = name, placeholder = "Design system primitives", w_full = true, autofocus = true, name = "Name" },
				},
			},
			dialog.Dialog {
				open = target,
				title = "Add a deployment target",
				body = "Releases built here are uploaded to this host and published from it.",
				size = "md",
				confirm = {
					label = "Add target",
					keep_open = true,
					on_click = function()
						if target_bad:peek() then
							refused:set("The host isn't reachable from this Mac. Check the address, then try again.")
						else
							target:set(false)
						end
					end,
				},
				ds.Form {
					ds.FormSection {
						title = "Target",
						description = "What it is called and where it lives.",
						TextField { value = target_name, label = "Name", placeholder = "Production", w_full = true, autofocus = true },
						ds.FormRow {
							Select {
								value = target_region,
								label = "Region",
								w_full = true,
								options = { { value = "eu", label = "Frankfurt (eu)" }, { value = "us", label = "Virginia (us)" } },
							},
							TextField {
								value = target_host,
								label = "Host",
								placeholder = "releases.example.com",
								w_full = true,
								error = function(): string?
									return if refused:get() ~= "" then "This host didn't answer." else nil
								end,
							},
						},
					},
					ds.FormSection {
						title = "Access",
						description = "How Nia proves it is allowed to publish.",
						TextField {
							value = target_token,
							label = "Deploy token",
							placeholder = "deploy_…",
							password = true,
							hint = "Kept in the system keychain; never synced.",
							w_full = true,
						},
						Checkbox { value = target_signed, label = "Require signed releases", description = "Unsigned builds are refused by the host." },
					},
					ds.FormError {
						id = "ov-target-error",
						title = "Couldn't add the target",
						message = function(): string
							return refused:get()
						end,
					},
				},
			},
			dialog.Dialog {
				open = discard,
				title = "Discard 3 changes?",
				body = "The edits to badge.luau, tokens.luau and nia-dark.json go for good. Stashed and committed work stays.",
				tone = "danger",
				confirm = { label = "Discard" },
			},
			dialog.Dialog {
				open = delete,
				title = "Delete nia/primitives?",
				body = "The branch goes from this Mac and from origin. Its pull request closes.",
				tone = "danger",
				size = "md",
				confirm_text = "nia/primitives",
				confirm = { label = "Delete branch" },
			},
			dialog.Sheet {
				open = sheet,
				title = "New pull request",
				description = "From nia/primitives into the base you choose.",
				foot = ui.row {
					gap = "$space.2",
					Button { "Cancel", tone = "secondary", on_click = ui.set(sheet, false) },
					Button { "Create pull request", on_click = ui.set(sheet, false) },
				},
				TextField { value = title, label = "Title", w_full = true },
				TextArea { value = body, label = "Description", placeholder = "What changed, and why", rows = 5, max_rows = 14, w_full = true },
				Select {
					value = base,
					label = "Base",
					w_full = true,
					options = { { value = "main", label = "main" }, { value = "release/0.3", label = "release/0.3" } },
				},
				Checkbox { value = draft, label = "Open as a draft", description = "Reviewers aren't asked until it's ready." },
			},
			dialog.Sheet {
				open = bottom,
				title = "Run output",
				side = "bottom",
				size = 300,
				ui.text { "pre-commit: luau-lsp … ok\npre-commit: zgx lint … ok", font = "$font.mono", text_size = "$font.size.sm", color = "$text.secondary", wrap = true },
			}
		)
	end,
}
