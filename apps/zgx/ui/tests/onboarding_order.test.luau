-- Setup's order (screens/onboarding/state + actions): where a run opens,
-- where Continue and Back go from every step, and the dots. Continue and
-- Back go through every step in order; only a run's start passes over pages
-- finished before it. The cases are in ui/onboarding_order.luau, mounted
-- (the modules need `ui`, which only a mounted app has). Run with
-- `zgx test ui onboarding`. Nothing here reaches Nia: its calls fail in a
-- test, and what it would answer is set straight on the state.

test("setup goes through its steps in order", function()
	local app = mount("onboarding_order.luau")
	expect(app:text("#result")).to_be("ok")
end)
