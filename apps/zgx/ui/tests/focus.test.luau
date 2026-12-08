-- Which of Nia's editable fields has the keyboard: the design system says
-- so (ds/focus), and the app's rules read it as `editableFocus`.

local Focus = require("../ds/focus")

test("a field that takes the keyboard is an editable with it", function()
	expect(Focus.focused()).to_be(false)
	local one = {}
	Focus.got(one)
	expect(Focus.focused()).to_be(true)
	-- (Another field takes it: the first gives it up.)
	local other = {}
	Focus.got(other)
	expect(Focus.focused()).to_be(true)
	Focus.left(one)
	expect(Focus.focused()).to_be(true)
	Focus.left(other)
	expect(Focus.focused()).to_be(false)
end)

test("the same field taking the keyboard again is the same editable", function()
	local one = {}
	Focus.got(one)
	Focus.got(one)
	expect(Focus.focused()).to_be(true)
	-- (It gives it up once, however often it took it.)
	Focus.left(one)
	expect(Focus.focused()).to_be(false)
	Focus.left(one)
	expect(Focus.focused()).to_be(false)
end)
