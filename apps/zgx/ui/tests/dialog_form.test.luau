-- Form dialogs: ds/form's rhythm (sections, the two-column row, the
-- summary of a refusal) inside ds.Dialog, and the dialog's own ways out
-- (Enter from a plain field, Escape). On ui/dialog_form_fixture.luau.

local DIALOG = `role:dialog "Add a deployment target"`
local TITLE = "Add a deployment target"

local function open(): any
	local app = mount("dialog_form_fixture.luau")
	app:resize(1200, 800)
	app:frames(30)
	app:click("#df-open")
	app:frames(40)
	return app
end

-- Whether the dialog titled `title` is on screen: in the tree, not hidden.
-- (ds.Dialog keeps its modal mounted, hidden, through its exit.)
local function shown(app: any, title: string): boolean
	for line in app:tree():gmatch("[^\n]+") do
		if line:find(`dialog "{title}"`, 1, true) then
			return line:find(" hidden", 1, true) == nil
		end
	end
	return false
end

-- A node's box in the tree: x, y, width and height in points. The first
-- line of its subtree that carries a box and isn't hidden.
local function box(app: any, selector: string): any
	for line in app:tree(selector):gmatch("[^\n]+") do
		local x, y, w, h = line:match(" (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
		if x and not line:find(" hidden", 1, true) then
			return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
		end
	end
	error(`no box for {selector}:\n{app:tree(selector)}`)
end

-- The box of the first line under `root` that says `words` (a label's or
-- a note's text line).
local function text_box(app: any, root: string, words: string): any
	for line in app:tree(root):gmatch("[^\n]+") do
		if line:find(words, 1, true) and not line:find(" hidden", 1, true) then
			local x, y, w, h = line:match(" (%-?[%d.]+),(%-?[%d.]+) ([%d.]+)x([%d.]+)")
			if x then
				return { x = tonumber(x) :: number, y = tonumber(y) :: number, w = tonumber(w) :: number, h = tonumber(h) :: number }
			end
		end
	end
	error(`no line saying {words} under {root}:\n{app:tree(root)}`)
end

local function says(tree: string, words: string): boolean
	return tree:find(words, 1, true) ~= nil
end

test("dialog form: its title, description, sections and fields show in reading order", function()
	local app = open()
	expect(`shown: {shown(app, TITLE)}`).to_be("shown: true")
	local tree = app:tree(DIALOG)
	for _, words in {
		"Add a deployment target",
		"Releases built here are uploaded",
		"Target",
		"What it is called and where it lives.",
		"Access",
		"How Nia proves it is allowed to publish.",
		"Require signed releases",
		"Unsigned builds are refused by the host.",
		"Kept in the system keychain; never synced.",
	} do
		expect(`{words}: {says(tree, words)}`).to_be(`{words}: true`)
	end
	-- Its refusal stays out of sight until something is refused.
	expect(`no refusal yet: {says(tree, "Give the target a name.")}`).to_be("no refusal yet: false")
	-- A section's title sits over its description, both over the first field.
	local title = text_box(app, DIALOG, ` text "Target" `)
	local what = text_box(app, DIALOG, `text "What it is called and where it lives."`)
	local field = text_box(app, DIALOG, `text "Name"`)
	expect(`title over description: {title.y + title.h <= what.y}`).to_be("title over description: true")
	expect(`description over field: {what.y + what.h <= field.y}`).to_be("description over field: true")
	-- Twelve points between the description's line and the first field's label.
	local gap = field.y - (what.y + what.h)
	expect(`section lead-in to field: {gap >= 8 and gap <= 16} ({gap})`).to_be(`section lead-in to field: true ({gap})`)
	expect(app:error()).to_be_nil()
end)

test("dialog form: two fields in a FormRow share one line and one width; the buttons sit in the foot", function()
	local app = open()
	local region = box(app, "#df-region")
	local host = box(app, "#df-host")
	expect(`same line: {math.abs(region.y - host.y) < 1}`).to_be("same line: true")
	expect(`same width: {math.abs(region.w - host.w) < 1} ({region.w} vs {host.w})`).to_be(`same width: true ({region.w} vs {host.w})`)
	expect(`host right of region: {host.x >= region.x + region.w}`).to_be("host right of region: true")
	-- The foot: Cancel left of the primary, both right of the form's fields,
	-- and under the panel's rule (a hairline above them).
	local cancel = box(app, `{DIALOG} >> role:button "Cancel"`)
	local confirm = box(app, `{DIALOG} >> role:button "Add target"`)
	expect(`confirm right of cancel: {confirm.x >= cancel.x + cancel.w}`).to_be("confirm right of cancel: true")
	expect(`same button line: {math.abs(confirm.y - cancel.y) < 1}`).to_be("same button line: true")
	local token = box(app, `{DIALOG} >> #df-token`)
	expect(`foot below fields: {cancel.y >= token.y + token.h}`).to_be("foot below fields: true")
	-- The two buttons end at the panel's inner edge (24 from its right).
	local dialog = box(app, DIALOG)
	local inset = (dialog.x + dialog.w) - (confirm.x + confirm.w)
	expect(`primary on the panel's padding edge: {inset >= 20 and inset <= 28} ({inset})`).to_be(`primary on the panel's padding edge: true ({inset})`)
	expect(app:error()).to_be_nil()
end)

test("dialog form: a refused save shows the summary as an alert and keeps what was typed", function()
	local app = open()
	-- Nothing typed: refused for the name.
	app:click(`{DIALOG} >> role:button "Add target"`)
	app:frames(30)
	local first = app:tree(DIALOG)
	expect(`says why: {says(first, "Give the target a name.")}`).to_be("says why: true")
	expect(`titled: {says(first, "Couldn't add the target")}`).to_be("titled: true")
	expect(`an alert: {first:find("alert") ~= nil}`).to_be("an alert: true")
	expect(`still open: {shown(app, TITLE)}`).to_be("still open: true")
	expect(`nothing saved: {app:state("df_saves")}`).to_be("nothing saved: 0")
	-- A name, no host: the summary now says what is still missing; the
	-- name that was typed is kept.
	app:type(`role:textbox "Name"`, "Production")
	app:frames(10)
	app:click(`{DIALOG} >> role:button "Add target"`)
	app:frames(30)
	local second = app:tree(DIALOG)
	expect(`names the host: {says(second, "Enter the host releases are uploaded to.")}`).to_be("names the host: true")
	expect(`typed name kept: {tostring(app:state("df_name")) == "Production"}`).to_be("typed name kept: true")
	-- The host, then Enter in a plain single-line field submits the form.
	app:type(`role:textbox "Host"`, "releases.example.com")
	app:frames(10)
	app:key("Enter")
	app:frames(220)
	expect(`saved once: {app:state("df_saves")}`).to_be("saved once: 1")
	expect(`closed after saving: {shown(app, TITLE)}`).to_be("closed after saving: false")
	expect(app:error()).to_be_nil()
end)

test("dialog form: Escape leaves a form that isn't held", function()
	local app = open()
	expect(`shown: {shown(app, TITLE)}`).to_be("shown: true")
	app:key("Escape")
	app:frames(220)
	expect(`closed after Escape: {shown(app, TITLE)}`).to_be("closed after Escape: false")
	expect(`nothing saved: {app:state("df_saves")}`).to_be("nothing saved: 0")
	expect(app:error()).to_be_nil()
end)
