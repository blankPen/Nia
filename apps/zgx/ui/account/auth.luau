-- This device's identity, as the host keeps it (src/auth.rs): whether it is in
-- a group, and the way in, with another device's pairing code. There is no
-- account: the identity is the device, and the relay only passes ciphertext
-- between the devices of a group
-- (`docs/plans/2026-12-02-device-pairing.md`).
--
--   auth.state:get()        "restoring" (a launch, until the engine answers),
--                           "signed_out" or "signed_in"
--   auth.user:get()         { id, name? }, signed in (the device's own)
--   auth.pairing:get()      this installation pairs with another device
--   auth.paired:get()       it is in a group, with the group's key
--   auth.sign_out(function() … end)
--   auth.pairing_status / pairing_code / pairing_join
--
-- A pairing installation is signed in as itself from the first run (its
-- identity is on disk); it is paired once it is in a group. The dev bearer
-- (`NIA_PAIRING=0`) is the one installation that is signed in without
-- pairing.

local M = {}

export type State = "restoring" | "signed_out" | "signed_in"
export type User = { id: string, name: string? }
export type Account = { state: State, user: User?, failure: string?, env: string }

-- The host's, kept current as the account changes. (A window it gives no
-- account, the intro's, reads signed out.)
M.account = ui.shared("account", { state = "signed_out", env = "none" } :: Account)

M.state = ui.computed(function(): State
	return (M.account:get() :: Account).state
end)
M.user = ui.computed(function(): User?
	return (M.account:get() :: Account).user
end)
M.failure = ui.computed(function(): string?
	return (M.account:get() :: Account).failure
end)
M.signed_in = ui.computed(function(): boolean
	return M.state:get() == "signed_in"
end)
-- Which relay this Nia talks to: "staging", "production" or "custom".
M.env = ui.computed(function(): string
	return (M.account:get() :: Account).env
end)
-- This installation is paired-device identity (`docs/plans/2026-12-02-device-pairing.md`):
-- the way in is another device's pairing code, not the browser.
M.pairing = ui.computed(function(): boolean
	return (M.account:get() :: any).pairing == true
end)
-- This pairing installation is in a group *with its key* (its identity alone
-- is signed in from the first run, so `state` is no guide, and a device that
-- typed a code into a keyed group is not paired until a member hands the key
-- over).
M.paired = ui.computed(function(): boolean
	return (M.account:get() :: any).paired == true
end)

-- Sign out: forget the group (and the device identity the engine holds). The
-- way back in is another device's pairing code.
function M.sign_out(done: (() -> ())?)
	ui.call("account.sign_out"):after(function()
		if done then
			done()
		end
	end, function() end)
end

-- Pairing. Every call answers with the engine's view; a failure rejects with
-- one of the outcome words (and "not_pairing" from an engine on the dev
-- bearer).
export type PairingStatus = {
	deviceId: string,
	groupId: string?,
	paired: boolean,
	-- The group key has not arrived yet: a member has to hand it over.
	awaitingKey: boolean,
	name: string,
	relayUrl: string,
}
export type PairingCodeView = {
	-- Six digits: read out or typed in. There is nothing to scan.
	code: string,
	groupId: string,
	expiresAt: number,
}
export type PairingJoin = {
	groupId: string,
	-- The group already had a key: a member has to hand it over.
	needsKey: boolean,
	expiresAt: number,
}

-- This device's pairing state. `synced` also collects a wrapped key another
-- device delivered, which is what makes a joiner paired.
function M.pairing_status(done: ((PairingStatus) -> ())?, failed: ((string) -> ())?)
	ui.call("account.pairing_status"):after(function(answer: unknown)
		if done then
			done(answer :: PairingStatus)
		end
	end, function(err: any)
		if failed then
			failed(err.message)
		end
	end)
end

-- Show a code for another device to enter.
function M.pairing_code(done: ((PairingCodeView) -> ())?, failed: ((string) -> ())?)
	ui.call("account.pairing_code"):after(function(answer: unknown)
		if done then
			done(answer :: PairingCodeView)
		end
	end, function(err: any)
		if failed then
			failed(err.message)
		end
	end)
end

-- Type another device's match code: this device joins the group it opens.
-- There is nobody to approve it — the code is the permission.
function M.pairing_join(code: string, done: ((PairingJoin) -> ())?, failed: ((string) -> ())?)
	ui.call("account.pairing_join", code):after(function(answer: unknown)
		if done then
			done(answer :: PairingJoin)
		end
	end, function(err: any)
		if failed then
			failed(err.message)
		end
	end)
end

return M
