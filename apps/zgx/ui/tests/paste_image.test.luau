-- A picture pasted into the composer (⌘V): carried with the message as one
-- dropped is, and shown in the draft as its chip, right where the caret was
-- — the draft says what it is about to send. Deleting the chip takes the
-- picture with it (an attachment nothing in the draft shows is one nobody
-- would mean to send); undo gives both back. On the chat page
-- (ui/chat_fixture.luau), its `paste_picture` command.

local function open(app: any)
	app:resize(900, 700)
	app:command("go_s1")
	app:frames(30)
	app:click('role:textbox "Message"')
	app:frames(10)
end

local function pasted(): any
	local app = mount("chat_fixture.luau")
	open(app)
	app:command("paste_picture")
	app:frames(10)
	return app
end

test("a pasted picture is chipped in the draft, and carried with the message", function()
	local app = pasted()
	expect(app:has('#chat-composer >> ~"Clipboard"')).to_be(true)
	app:key("Enter")
	app:frames(30)
	local calls = app:state("calls")
	-- (A picture with a name goes as its name, not as its number.)
	expect(calls).to_contain("(nia-attachment:1)")
	expect(calls).to_contain("att:assets/favicons/zgx.png|upload")
	expect(app:error()).to_be(nil)
end)

test("deleting the chip takes its picture with it, and undo gives both back", function()
	local app = pasted()
	-- (The caret is right after the chip it was pasted as, past the space
	-- that follows it: one backspace takes the space, the next the chip.)
	app:key("backspace")
	app:frames(5)
	expect(app:has('#chat-composer >> ~"Clipboard"')).to_be(true)
	app:key("backspace")
	app:frames(10)
	expect(app:has('#chat-composer >> ~"Clipboard"')).to_be(false)
	app:key("cmd+z")
	app:frames(30)
	expect(app:has('#chat-composer >> ~"Clipboard"')).to_be(true)
	expect(app:error()).to_be(nil)
end)
