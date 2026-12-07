-- Which of Nia's editable fields has the keyboard, if any: the fields
-- (ds/field) and the ones the design system makes itself (the palette's
-- search, the file tree's filter, the code editor) tell it as they take
-- it and give it up. `M.state` is true while one of them has it — the
-- app's rules read it (screens/shell/keymap's `editableFocus`).
--
-- Only one field has the keyboard at a time, so one is enough: the last
-- to take it, and the one giving it up gives it up only if it is still
-- that one (a field made again takes the saying with it).

local M = {}

-- The field that has it, by its own token.
local current: any = nil

-- Whether it is one: what the app's rules read. (None where there's no
-- interface: a test reading the module alone.)
M.state = (if ui ~= nil then ui.state("ds_editable_any", false) else nil) :: State<boolean>?

--- A field has the keyboard (its own token says which).
function M.got(token: any)
	if current == token then
		return
	end
	current = token
	if M.state then
		M.state:set(true)
	end
end

--- A field gave the keyboard up.
function M.left(token: any)
	if current ~= token then
		return
	end
	current = nil
	if M.state then
		M.state:set(false)
	end
end

--- Whether a field has the keyboard now.
function M.focused(): boolean
	return current ~= nil
end

--- The props of a field that is editable, so the keyboard's in it is
--- said: the props are its own token (a field made again takes the
--- saying with it, as the one before it gave the keyboard up).
function M.editable(props: { [any]: any }): { [any]: any }
	local p = props
	local on_focus, on_blur = props.on_focus, props.on_blur
	p.on_focus = function(...)
		M.got(p)
		if type(on_focus) == "function" then
			on_focus(...)
		end
	end
	p.on_blur = function(...)
		M.left(p)
		if type(on_blur) == "function" then
			on_blur(...)
		end
	end
	return p
end

return M
