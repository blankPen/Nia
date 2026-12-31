-- Forms inside dialogs and sheets: one rhythm for a form's fields, its
-- groups of them, the rows that sit side by side, and the line that says
-- why the whole form wasn't taken.
--
-- A dialog's content is a plain column: whatever a caller puts in it is
-- spaced by the dialog's own gap. A form asks for more structure than
-- that. `Form` gives its fields one rhythm (16 points apart);
-- `FormSection` names a group of related fields with a lead-in that reads
-- above them, not like another field label; `FormRow` sets two or three
-- fields side by side at the same width; `FormError` is the summary of a
-- refusal at the end of the form, inside it so it scrolls with the fields
-- it is about and is seen before the buttons.
--
--   Form {
--     FormSection { title = "Connection", description = "Where Nia reaches it.",
--       TextField { value = url, label = "URL", w_full = true } },
--     FormSection { title = "Sign-in", FormRow { Select { … }, TextField { … } } },
--     FormError { message = function() return refused:get() end },
--   }
--
-- (Field labels, hints and field-level errors stay with the fields
-- themselves: ds/text_field, ds/text_area, ds/select and the rest share
-- ds/field's frame, which puts the label over the box and the error under
-- it on a line held for it.)

local control = require("@self/control")
local Icon = require("@self/icon")

local M = {}

type ChildList = { any }

local function children(props: { [any]: any }): ChildList
	local out: ChildList = {}
	for _, c in ipairs(props) do
		table.insert(out, c)
	end
	return out
end

export type FormProps = {
	-- Between top-level items (sections or loose fields). Defaults to 16.
	gap: any?,
	-- For a test or a screenshot to find the form by.
	id: string?,
	[number]: Child,
}

-- The form's column: its fields in one rhythm, top to bottom.
local Form = ui.component(function(props: FormProps): Node
	return ui.column {
		id = props.id,
		w_full = true,
		gap = props.gap or "$space.4",
		table.unpack(children(props)),
	}
end)

export type SectionProps = {
	-- What this group of fields is about, on its own line over them.
	title: (string | Message | () -> string)?,
	-- A sentence under the title, saying what the group means or how it is
	-- used. Kept to one or two lines; longer help belongs under its field.
	description: (string | Message | () -> string)?,
	gap: any?,
	id: string?,
	[number]: Child,
}

-- A titled group of related fields. Its title is the form's third voice:
-- stronger than a field's label (which is quiet, above its box), quieter
-- than the dialog's title. Rows read title → description → fields.
local Section = ui.component(function(props: SectionProps): Node
	local kids = children(props)
	local head = nil
	if props.title or props.description then
		head = ui.column {
			w_full = true,
			gap = "$space.1",
			if props.title
				then ui.text {
					props.title,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					weight = "$font.weight.semibold",
					color = "$text.primary",
					wrap = true,
				}
				else nil,
			if props.description
				then ui.text {
					props.description,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					color = "$text.tertiary",
					wrap = true,
				}
				else nil,
		}
	end
	return ui.column {
		id = props.id,
		w_full = true,
		gap = props.gap or "$space.3",
		head,
		table.unpack(kids),
	}
end)

export type RowProps = {
	-- Between the columns. Defaults to 12.
	gap: any?,
	-- The share each column takes of the row; equal by default.
	shares: { number }?,
	id: string?,
	[number]: Child,
}

-- Two (or three) fields on one line, the same height each and each as
-- wide as the others: the form's two-column grid. A field that needs the
-- whole line's room (a URL, a command, a long label) stays outside it.
local Row = ui.component(function(props: RowProps): Node
	local kids = children(props)
	local shares = props.shares
	local out: { any } = {
		id = props.id,
		w_full = true,
		gap = props.gap or "$space.3",
		items = "start",
	}
	for i, c in ipairs(kids) do
		table.insert(out, ui.column {
			grow = if shares and shares[i] then shares[i] else 1,
			basis = 0,
			min_w = 0,
			c,
		})
	end
	return ui.row(out)
end)

export type ErrorProps = {
	-- What went wrong, in the person's words. May be a function of state;
	-- drawn only while it says something.
	message: (string | Message | () -> string)?,
	-- A short heading over it ("Couldn't save the server"). Left out, the
	-- message stands alone on the glyph's line.
	title: (string | Message | () -> string)?,
	-- For a test to find it.
	id: string?,
}

-- The form's error summary: a tinted, edged line at the foot of the
-- content, the danger glyph at its start, the title over the message.
-- Marked `role = "alert"` and `live = "assertive"` so a screen reader
-- hears a refusal as it arrives; a field's own error (under the field that
-- is wrong) stays quiet and polite. Both may show: the field says where,
-- this says what happened to the save.
local Error = ui.component(function(props: ErrorProps): Node
	local message = props.message
	local title = props.title
	local function said(): string
		local v = control.value(message)
		return if type(v) == "string" then v else ""
	end
	local function heading(): string
		local v = control.value(title)
		return if type(v) == "string" then v else ""
	end
	return ui.show(function(): boolean
		return said() ~= ""
	end, ui.row {
		id = props.id,
		w_full = true,
		role = "alert",
		live = "assertive",
		items = "start",
		gap = "$space.2",
		px = "$space.3",
		py = "$nia.space.snug",
		rounded = "$radius.lg",
		border = 1,
		bg = "$nia.tone.danger.wash",
		border_color = "$nia.tone.danger.edge",
		-- (Two points down: the glyph sits on the first line's text, not
		-- its box.)
		ui.div {
			shrink = 0,
			pt = ui.raw(2, "centres a 14 glyph on the 18 first line"),
			color = "$nia.tone.danger.ink",
			Icon { name = "danger-triangle", size = 14 },
		},
		ui.column {
			grow = 1,
			min_w = 0,
			gap = "$nia.space.hair",
			if title
				then ui.text {
					heading,
					text_size = "$font.size.sm",
					line_height = "$font.line.sm",
					weight = "$font.weight.medium",
					color = "$text.primary",
					wrap = true,
				}
				else nil,
			ui.text {
				said,
				text_size = "$font.size.sm",
				line_height = "$font.line.sm",
				color = if title then "$text.secondary" else "$text.primary",
				wrap = true,
			},
		},
	})
end)

M.Form = Form
M.FormSection = Section
M.FormRow = Row
M.FormError = Error

return M
