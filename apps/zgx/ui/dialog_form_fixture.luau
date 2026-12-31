-- A form dialog of the design system on its own, for
-- tests/dialog_form.test.luau and screenshots: two sections (the first
-- with a two-column row), a segmented choice, a checkbox, and the form's
-- own refusal. Nothing here talks to an engine.
require("@app/test_english")
local ds = require("@ds")
ds.setup()

local open = ui.state("df_open", false)
local refused = ui.state("df_refused", "")
local saved = ui.state("df_saves", 0)
local name = ui.state("df_name", "")
local region = ui.state("df_region", "eu")
local host = ui.state("df_host", "")
local token = ui.state("df_token", "")
local signed = ui.state("df_signed", true)

local function open_dialog()
	refused:set("")
	name:set("")
	region:set("eu")
	host:set("")
	token:set("")
	signed:set(true)
	open:set(true)
end

local function submit()
	if string.match(name:get(), "%S") == nil then
		refused:set("Give the target a name.")
		return
	end
	if string.match(host:get(), "%S") == nil then
		refused:set("Enter the host releases are uploaded to.")
		return
	end
	refused:set("")
	saved:set(saved:peek() + 1)
	open:set(false)
end

return ui.column {
	w_full = true,
	h_full = true,
	p = "$space.6",
	gap = "$space.4",
	ui.text { "Deployment targets", text_size = "$font.size.lg", weight = "$font.weight.semibold", color = "$text.primary" },
	ds.Button { id = "df-open", "Add a deployment target", on_click = open_dialog },
	ds.Dialog {
		open = open,
		title = "Add a deployment target",
		body = "Releases built here are uploaded to this host and published from it.",
		size = "md",
		confirm = { label = "Add target", keep_open = true, on_click = submit },
		ds.Form {
			ds.FormSection {
				title = "Target",
				description = "What it is called and where it lives.",
				ds.TextField {
					id = "df-name",
					value = name,
					label = "Name",
					placeholder = "Production",
					w_full = true,
					autofocus = true,
				},
				ds.FormRow {
					ds.Select {
						id = "df-region",
						value = region,
						label = "Region",
						w_full = true,
						options = {
							{ value = "eu", label = "Frankfurt (eu)" },
							{ value = "us", label = "Virginia (us)" },
						},
					},
					ds.TextField {
						id = "df-host",
						value = host,
						label = "Host",
						placeholder = "releases.example.com",
						w_full = true,
					},
				},
			},
			ds.FormSection {
				title = "Access",
				description = "How Nia proves it is allowed to publish.",
				ds.TextField {
					id = "df-token",
					value = token,
					label = "Deploy token",
					placeholder = "deploy_…",
					password = true,
					hint = "Kept in the system keychain; never synced.",
					w_full = true,
				},
				ds.Checkbox {
					value = signed,
					label = "Require signed releases",
					description = "Unsigned builds are refused by the host.",
				},
			},
			ds.FormError {
				id = "df-error",
				title = "Couldn't add the target",
				message = function(): string
					return refused:get()
				end,
			},
		},
	},
}
