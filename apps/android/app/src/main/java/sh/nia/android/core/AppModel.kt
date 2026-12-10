package sh.nia.android.core

import android.app.Application
import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.Uri
import android.net.NetworkCapabilities
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import sh.nia.android.design.Appearance
import sh.nia.android.design.ThemeMode
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.nia_core.ConnectivityState
import uniffi.nia_core.PairingCodeView
import uniffi.nia_core.PairingDevice
import uniffi.nia_core.PairingJoinView
import uniffi.nia_core.pairingCollect
import uniffi.nia_core.pairingDevice
import uniffi.nia_core.pairingJoin
import uniffi.nia_core.pairingLeave
import uniffi.nia_core.pairingNewCode
import uniffi.nia_core.pairingRenameDevice
import uniffi.nia_core.pairingSetDefaultName
import uniffi.nia_core.ProjectView
import uniffi.nia_core.SendState
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import uniffi.nia_core.ChatConfig
import uniffi.nia_core.ClientEvent
import uniffi.nia_core.ClientListener
import uniffi.nia_core.Connectivity
import uniffi.nia_core.CoreClient
import uniffi.nia_core.CoreConfig
import uniffi.nia_core.Credentials
import uniffi.nia_core.DemoFixture
import uniffi.nia_core.DemoOptions
import uniffi.nia_core.NewSession
import uniffi.nia_core.SandboxLevel
import uniffi.nia_core.SendRequest
import uniffi.nia_core.BusyPolicy
import uniffi.nia_core.SessionRow
import uniffi.nia_core.SessionTarget
import uniffi.nia_core.StreamSpeed
import uniffi.nia_core.TranscriptScale
import uniffi.nia_core.WorkspaceSnapshot
import uniffi.nia_core.WorktreeSpec
import uniffi.nia_core.authProductionEdgeUrl
import java.io.File
import java.util.UUID

/** How the app was launched (adb extras mirror the iOS launch arguments). */
data class LaunchOptions(
    val demo: Boolean = false,
    val fast: Boolean = false,
    val longReply: Boolean = false,
    val big: Boolean = false,
    val huge: Boolean = false,
    val noProjects: Boolean = false,
    val signedOut: Boolean = false,
    val route: String? = null,
    /** `--es companion companions|terminal|side-chat:<id>|subagent:<tool id>`: open it over the routed chat (screenshots). */
    val companion: String? = null,
    /** `--ez terminal-demo true`: the opened terminal types a short script. */
    val terminalDemo: Boolean = false,
    val wallpaper: String? = null,
    val wallpaperEffect: String? = null,
    /** `--ez voice-preview true`: the scripted call (debuggable builds). */
    val voicePreview: Boolean = false,
    /** `--ez voice-stage true`: open the call stage at launch (with the preview). */
    val voiceStage: Boolean = false,
    /** `--ez remote-voice true`: offer voice before any host advertises it. */
    val remoteVoice: Boolean = false,
    /** `--ez voice-selftest true`: log a host-less WebRTC offer (debuggable builds). */
    val voiceSelfTest: Boolean = false,
    /** `--es dev-user <id> --es dev-org <id>`: a dev bearer for an `AUTH_MODE=dev` edge, not persisted (debuggable builds). */
    val dev: Pair<String, String>? = null,
    /** `--es edge <url>`: a local edge in place of production (debuggable builds). */
    val edge: String? = null,
    /** `--ez no-relay-layer true`: behave as a build without the relay layer does, an old phone in an account of new devices (debuggable builds). */
    val noRelayLayer: Boolean = false,
    /** `--es send-on-open <text>`: with `route chat:<id>`, send this once the session is open, for rigs (debuggable builds). */
    val sendOnOpen: String? = null,
)

/**
 * App-wide state owner: holds the Rust [CoreClient], republishes its
 * snapshots as flows, and fans session events out to screens. Core events
 * arrive on Rust threads and hop to the main thread here.
 */
class AppModel(private val app: Application) {
    private val scope = MainScope()
    private val main = Handler(Looper.getMainLooper())
    val credentials = CredentialStore(app)
    val wallpaper = WallpaperStore(app)

    init {
        // The name the other devices see this one by, until the user sets
        // one: the phone's model. It sits beside the identity, so it is
        // there before the first pairing reports a name.
        runCatching { pairingSetDefaultName(identityDir.path, deviceModel()) }
    }

    /** The app-wide voice call (one at a time, outlives screens). */
    val voice: sh.nia.android.voice.VoiceController by lazy {
        sh.nia.android.voice.VoiceController(app, client, workspace)
    }

    private val _client = MutableStateFlow<CoreClient?>(null)
    val client: StateFlow<CoreClient?> = _client.asStateFlow()

    private val _workspace = MutableStateFlow<WorkspaceSnapshot?>(null)
    val workspace: StateFlow<WorkspaceSnapshot?> = _workspace.asStateFlow()

    private val _connectivity = MutableStateFlow<Connectivity?>(null)
    val connectivity: StateFlow<Connectivity?> = _connectivity.asStateFlow()

    /** Chat ids whose session or composer changed. */
    private val _sessionEvents = MutableSharedFlow<String>(extraBufferCapacity = 256)
    val sessionEvents: SharedFlow<String> = _sessionEvents

    /** App-wide snackbars ("Archived · Undo", open failures) shown by the shell. */
    val toasts = MutableSharedFlow<Toast>(extraBufferCapacity = 8)

    fun toast(message: String, action: String? = null, run: (() -> Unit)? = null) {
        toasts.tryEmit(Toast(message, action, run))
    }

    private val settings = app.getSharedPreferences("settings", 0)
    private val _appearance = MutableStateFlow(
        Appearance(
            runCatching { ThemeMode.valueOf(settings.getString("theme", "System")!!) }.getOrDefault(ThemeMode.System),
            settings.getBoolean("dynamicColor", false),
        ),
    )
    val appearance: StateFlow<Appearance> = _appearance.asStateFlow()

    fun setAppearance(value: Appearance) {
        _appearance.value = value
        settings.edit().putString("theme", value.mode.name).putBoolean("dynamicColor", value.dynamicColor).apply()
    }

    /** Sessions grouped by project in place of the flat Recent list. */
    private val _groupByProject = MutableStateFlow(settings.getBoolean("groupByProject", false))
    val groupByProject: StateFlow<Boolean> = _groupByProject.asStateFlow()

    fun setGroupByProject(on: Boolean) {
        _groupByProject.value = on
        settings.edit().putBoolean("groupByProject", on).apply()
    }

    /** Folded sidebar groups (pinned, recent, project groups), kept on this device. */
    private val _collapsed = MutableStateFlow(settings.getStringSet("collapsedGroups", emptySet())!!.toSet())
    val collapsed: StateFlow<Set<String>> = _collapsed.asStateFlow()

    fun setGroupCollapsed(id: String, collapsed: Boolean) {
        _collapsed.value = if (collapsed) _collapsed.value + id else _collapsed.value - id
        settings.edit().putStringSet("collapsedGroups", _collapsed.value).apply()
    }

    /** Unsent composer text per chat (and the new-session page), kept across launches. */
    val drafts = Drafts(app)

    /** The demo keeps the new-session page in memory only: one run's leftovers must not seed the next. */
    private val persistsNewSession get() = !launch.demo
    private var volatileNewSessionText = ""

    /** What was typed on the new-session page when it was closed unsent. */
    var newSessionText: String
        get() = if (persistsNewSession) drafts.load(Drafts.NEW_SESSION) else volatileNewSessionText
        set(value) {
            if (persistsNewSession) drafts.save(Drafts.NEW_SESSION, value) else volatileNewSessionText = value
        }

    /** Images staged there (this launch only). */
    var newSessionImages: List<sh.nia.android.ui.StagedImage> = emptyList()

    /** The new-session page's options (project, host, branch, model, effort), kept across launches. */
    var lastDraft: NewSessionDraft = storedDraft()
        set(value) {
            field = value
            if (persistsNewSession) {
                settings.edit()
                    .putString("draft.project", value.projectId)
                    .putString("draft.host", value.hostId)
                    .putString("draft.harness", value.harness)
                    .putString("draft.model", value.model)
                    .putString("draft.effort", value.effort)
                    .apply()
            }
        }

    private fun storedDraft() = NewSessionDraft(
        projectId = settings.getString("draft.project", null),
        hostId = settings.getString("draft.host", null),
        harness = settings.getString("draft.harness", null) ?: "claude-code",
        model = settings.getString("draft.model", null),
        effort = settings.getString("draft.effort", null),
    )

    var launch = LaunchOptions()
        private set

    val isDemo: Boolean get() = _client.value?.isDemo() == true
    private var refreshScheduled = false
    /** The pending sign-in's OAuth `state` (persisted: the process may die while the browser is up). */
    private val listener = object : ClientListener {
        override fun onEvent(event: ClientEvent) {
            main.post { handle(event) }
        }
    }

    fun boot(options: LaunchOptions) {
        launch = options
        if (_client.value != null) return
        if (options.signedOut) {
            credentials.clear()
            // For a paired device the way in *is* the identity on disk: a
            // fresh start means forgetting it too.
            identityDir.deleteRecursively()
        }
        // The demo starts from the in-memory defaults, never a real account's options.
        if (options.demo) lastDraft = NewSessionDraft()
        watchNetwork()
        // `wallpaper <path>` / `wallpaper none` and `wallpaper-effect <name>`:
        // set the wallpaper at launch (screenshots, tests).
        options.wallpaper?.let { path ->
            if (path == "none") wallpaper.remove() else scope.launch { wallpaper.set(File(path)) }
        }
        options.wallpaperEffect?.let { name ->
            WallpaperStore.effects.firstOrNull { it.name.equals(name, ignoreCase = true) }?.let(wallpaper::setEffect)
        }
        if (options.remoteVoice) voice.forced = true
        if (options.voicePreview && voice.preview() && options.voiceStage) voice.requestStage()
        if (options.voiceSelfTest) voice.selfTest()
        val stored = credentials.stored()
        when {
            options.dev != null -> start(Credentials.Dev(options.dev.first, options.dev.second))
            // A `route` with nobody signed in opens on the demo (screenshots, tests).
            options.demo || options.route != null && stored == null -> start(Credentials.Demo(demoOptions()))
            stored != null -> start(stored)
            // A paired device keeps its own identity: no account, no keystore.
            pairingStatus()?.paired == true -> start(Credentials.Paired)
        }
        // Relative times ("4m") and staleness age without events.
        scope.launch {
            while (true) {
                delay(30_000)
                // Nothing is looking, and this process may not be suspended for a long time.
                if (inForeground) refreshWorkspace()
            }
        }
    }

    fun demoOptions() = DemoOptions(
        fixture = if (launch.noProjects) DemoFixture.NO_PROJECTS else DemoFixture.STANDARD,
        transcriptScale = when {
            launch.huge -> TranscriptScale.Huge
            launch.big -> TranscriptScale.Big
            else -> TranscriptScale.Normal
        },
        streamSpeed = if (launch.fast) StreamSpeed.FAST else StreamSpeed.REALISTIC,
        longReply = launch.longReply,
    )

    private val coreDir get() = File(app.filesDir, "core")

    /**
     * This device's own identity (`device.json`) and its group membership
     * (`pairing.json`). It belongs to the *device*, not to an account: it
     * outlives a sign-in, and it is kept out of the account store.
     */
    private val identityDir get() = File(app.filesDir, "identity")

    /** Local docs belong to one identity: another account starts empty. */
    private fun claimCoreDir(credentials: Credentials) {
        val owner = when (credentials) {
            is Credentials.Dev -> "${credentials.userId}/${credentials.orgId}"
            is Credentials.Paired -> "paired"
            is Credentials.Demo -> return
        }
        val marker = File(coreDir, ".owner")
        if (runCatching { marker.readText() }.getOrNull() != owner) coreDir.deleteRecursively()
        coreDir.mkdirs()
        marker.writeText(owner)
    }

    private fun start(credentials: Credentials): Boolean {
        val demo = credentials is Credentials.Demo
        val dir = if (demo) File(app.filesDir, "demo") else coreDir
        if (!demo) claimCoreDir(credentials)
        dir.mkdirs()
        val config = CoreConfig(
            edgeUrl = edgeUrl,
            dataDir = dir.path,
            identityDir = identityDir.path,
            deviceId = deviceId,
            deviceName = deviceName(),
            platform = "android",
            appVersion = app.packageManager.getPackageInfo(app.packageName, 0).versionName ?: "0",
            // Not behind a remote flag: rooms have to hear this from the build for the 14 days
            // before any engine flips (docs/design/relay-mobile.md). The room's answer decides the rest.
            relayLayer = !launch.noRelayLayer,
        )
        return try {
            val client = CoreClient(config, credentials, listener)
            _client.value = client
            client.setNetworkOnline(networkPath.online)
            refreshWorkspace()
            client.preloadSessions()
            true
        } catch (e: Exception) {
            Log.e("Nia", "core start failed", e)
            false
        }
    }

    fun startDemo() {
        start(Credentials.Demo(demoOptions()))
    }

    val edgeUrl: String get() = launch.edge ?: authProductionEdgeUrl()

    // ── pairing (docs/plans/2026-12-02-device-pairing.md) ───────────────────

    /**
     * This device's pairing state: its id, its name, and the group it is in.
     * Read from the identity directory: no network, no account.
     */
    fun pairingStatus(): PairingDevice? = runCatching {
        pairingDevice(identityDir.path, edgeUrl)
    }.getOrNull()

    /**
     * Open a group with a six-digit match code, to read out or type in.
     * The code is registered with the relay, which keeps only its stretched
     * verifier: whoever types the code is let in, and the relay still cannot
     * read the code back out of its own database. (Six digits — a million
     * guesses — are not enough for that to hold; codes minted before the
     * change are still taken until they expire.)
     */
    suspend fun newPairingCode(): PairingCodeView =
        pairingNewCode(identityDir.path, edgeUrl)

    /**
     * Type another device's match code and join the group it opens. Nobody
     * approves it: the code is the permission. The two devices agree the
     * group key with X25519, so the relay never held it.
     */
    suspend fun joinPairingCode(code: String): PairingJoinView =
        pairingJoin(identityDir.path, edgeUrl, code)

    /**
     * Collect what the relay knows: a key a member handed over, the group it
     * is in, and the key agreed with the device that opened it.
     */
    suspend fun collectPairing(): PairingDevice? = runCatching {
        pairingCollect(identityDir.path, edgeUrl)
    }.getOrNull()

    /**
     * Start as a paired device: the identity and the group's key stay in the
     * identity directory, and the platform never sees them.
     */
    fun startPaired(): Boolean {
        if (_client.value != null) return true
        return start(Credentials.Paired)
    }

    private val deviceId: String
        get() {
            val prefs = app.getSharedPreferences("device", 0)
            prefs.getString("deviceId", null)?.let { return it }
            val id = "android-" + UUID.randomUUID().toString().take(8)
            prefs.edit().putString("deviceId", id).apply()
            return id
        }

    private fun deviceName(): String =
        Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL

    /** The phone's model ("Pixel 8 Pro"): the name the other devices see this one by. */
    private fun deviceModel(): String =
        Build.MODEL.takeIf { it.isNotBlank() }
            ?: Build.MANUFACTURER.takeIf { it.isNotBlank() }
            ?: "Android"

    /** This device's name, as the other devices see it. */
    val currentDeviceName: String
        get() = pairingStatus()?.name ?: ""

    /**
     * Rename this device: the name the other devices see it by.
     *
     * The relay keeps the name it shows, so the rename has to reach it — the
     * other devices read the peers list, not each other. The name is kept
     * beside the identity too, so the next pairing reports it.
     */
    suspend fun renameDevice(name: String) {
        pairingRenameDevice(identityDir.path, edgeUrl, name)
    }

    /** Whether this device is in a pairing group (a phone usually is, with no account). */
    val isPaired: Boolean get() = pairingStatus()?.paired == true

    /** The user signing out: this device forgets the account's local docs. */
    fun signOut() = signOutLocally(forget = true)

    /**
     * Leave the group: this phone stops syncing and is local-only again.
     *
     * The relay is told so the other devices see this one gone (best effort:
     * leaving must work offline), and the local copy goes with it — pairing
     * again fetches it back from the relay, which keeps the device's rows.
     * The identity stays, so that fetch finds this phone's own history.
     */
    suspend fun leavePairing() {
        pairingLeave(identityDir.path, edgeUrl)
        signOut()
    }

    /**
     * Drop the client. Only a sign-out the user asked for deletes the store:
     * an expired session keeps it (the outbox may hold unsent messages), and
     * the `.owner` marker still keeps a different account out of it.
     */
    private fun signOutLocally(forget: Boolean) {
        voice.stop()
        val wasDemo = isDemo
        endDeliveryHold()
        lastDeliveryActivity = 0L
        terminals.signOut()
        _client.value?.shutdown()
        _client.value = null
        _workspace.value = null
        _connectivity.value = null
        if (!wasDemo) {
            credentials.clear()
            if (forget) coreDir.deleteRecursively()
        }
        // Nothing of the account stays in memory (or seeds the next one's new session).
        lastDraft = NewSessionDraft()
        newSessionText = ""
        newSessionImages = emptyList()
    }

    /** This device's name: pairing has no account, the device is the identity. */
    val accountName: String
        get() = when {
            isDemo -> "Demo"
            _client.value == null -> "Signed out"
            else -> pairingStatus()?.name ?: "This device"
        }

    val accountDetail: String
        get() = when {
            isDemo -> "Offline demo workspace"
            pairingStatus()?.paired == true -> "In a group with other devices"
            else -> "This device only"
        }

    // ── events ─────────────────────────────────────────────────────────────

    private fun handle(event: ClientEvent) {
        when (event) {
            is ClientEvent.WorkspaceChanged -> scheduleRefresh()
            is ClientEvent.SessionChanged -> _sessionEvents.tryEmit(event.chatId)
            is ClientEvent.ComposerChanged -> _sessionEvents.tryEmit(event.chatId)
            is ClientEvent.ConnectivityChanged -> _connectivity.value = event.connectivity
        }
    }

    /** Coalesce bursts of registry frames into one rebuild per loop turn. */
    private fun scheduleRefresh() {
        if (refreshScheduled) return
        refreshScheduled = true
        main.post {
            refreshScheduled = false
            refreshWorkspace()
        }
    }

    fun refreshWorkspace() {
        val client = _client.value ?: return
        _workspace.value = client.workspace()
        sweepFreshSideChats()
    }

    private var inForeground = true

    /**
     * iOS suspends a backgrounded app, which is what stops its sockets. Android may not for
     * hours (before 14, a process just stays running with its keepalives waking the radio),
     * so once delivery has had its time the core is told to let go of them. Not during a
     * call, which runs in the background on purpose.
     */
    private val rest = object : Runnable {
        override fun run() {
            if (inForeground) return
            if (voice.live) main.postDelayed(this, REST_RECHECK_MS) else _client.value?.onBackgroundIdle()
        }
    }

    fun onForeground() {
        inForeground = true
        main.removeCallbacks(rest)
        endDeliveryHold()
        _client.value?.onForeground()
        refreshWorkspace()
    }

    /** When the user last sent something (elapsed realtime). */
    private var lastDeliveryActivity = 0L

    fun noteDeliveryActivity() {
        lastDeliveryActivity = SystemClock.elapsedRealtime()
    }

    fun onBackground() {
        inForeground = false
        // Give the already-durable room outbox and host wake time to reach
        // the edge when the user leaves right after tapping Send.
        endDeliveryHold()
        val recent = lastDeliveryActivity != 0L && SystemClock.elapsedRealtime() - lastDeliveryActivity < 120_000
        val pending = _workspace.value?.let { ws ->
            (ws.front.pinned + ws.front.sections.flatMap { it.sessions } + ws.front.recent)
                .any { it.sendState == SendState.SENDING || it.sendState == SendState.QUEUED }
        } == true
        if (_client.value != null && !isDemo && (recent || pending)) DeliveryService.hold(app, 25_000)
        _client.value?.onBackground()
        main.removeCallbacks(rest)
        main.postDelayed(rest, REST_AFTER_MS)
    }

    private fun endDeliveryHold() = DeliveryService.release(app)

    /**
     * Pull to refresh: redial the registry and rooms and re-probe health (the
     * same resync as returning to the foreground), then return once the
     * workspace has updated — at least [minimum] ms so the spinner doesn't
     * flicker, at most [maximum] if nothing changes.
     */
    suspend fun refresh(minimum: Long = 600, maximum: Long = 3_000) {
        val started = SystemClock.elapsedRealtime()
        val before = _workspace.value
        onForeground()
        withTimeoutOrNull(maximum) {
            // A reconnecting/offline blip from the redial isn't the resync landing.
            combine(_workspace, _connectivity) { ws, c -> ws to c }.first { (ws, c) ->
                ws != before && c?.state != ConnectivityState.RECONNECTING && c?.state != ConnectivityState.OFFLINE
            }
        }
        val wait = minimum - (SystemClock.elapsedRealtime() - started)
        if (wait > 0) delay(wait)
    }

    private val networkPath = NetworkPathTracker(
        setOnline = {
            Log.i("Nia", "network: ${if (it) "online" else "no path"}")
            _client.value?.setNetworkOnline(it)
        },
        pathChanged = {
            Log.i("Nia", "network: path changed")
            _client.value?.networkPathChanged()
        },
    )

    private fun watchNetwork() {
        val cm = app.getSystemService(ConnectivityManager::class.java) ?: return
        networkPath.seed(cm.activeNetwork?.let { n -> cm.getNetworkCapabilities(n)?.let { networkShape(n, it) } })
        cm.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            // onAvailable says nothing here that this doesn't: it always follows immediately.
            override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                val shape = networkShape(network, capabilities)
                main.post { networkPath.update(shape) }
            }

            override fun onBlockedStatusChanged(network: Network, blocked: Boolean) {
                main.post { networkPath.setBlocked(blocked) }
            }

            override fun onLost(network: Network) {
                main.post { networkPath.update(null) }
            }
        })
    }

    // ── writes ─────────────────────────────────────────────────────────────

    private inline fun attempt(what: String, body: () -> Unit) {
        try {
            body()
        } catch (e: Exception) {
            Log.w("Nia", "$what failed", e)
        }
    }

    fun setPinned(id: String, pinned: Boolean) = attempt("pin") {
        val c = _client.value ?: return
        if (pinned) c.pinSession(id) else c.unpinSession(id)
    }

    /** Archive from anywhere, with an Undo snackbar. */
    fun archive(id: String) {
        val c = _client.value
        if (c == null) {
            toast("Couldn't archive this chat")
            return
        }
        try {
            c.archiveSession(id)
        } catch (e: Exception) {
            Log.w("Nia", "archive failed", e)
            toast("Couldn't archive this chat")
            return
        }
        toast("Archived", "Undo") { unarchive(id) }
    }

    fun unarchive(id: String) {
        val c = _client.value ?: return
        try {
            c.unarchiveSession(id)
        } catch (e: Exception) {
            Log.w("Nia", "unarchive failed", e)
            toast("Couldn't restore this chat")
        }
    }
    fun rename(id: String, title: String) = attempt("rename") { _client.value?.renameSession(id, title) }
    fun markSeen(id: String) = attempt("seen") { _client.value?.markSeen(id) }
    fun setSectionCollapsed(id: String, collapsed: Boolean) = attempt("collapse") { _client.value?.setSectionCollapsed(id, collapsed) }
    fun move(id: String, toSection: String?) = attempt("assign") { _client.value?.assignSection(id, toSection) }
    fun movePin(id: String, after: String?, before: String?) = attempt("move pin") { _client.value?.movePin(id, after, before) }
    fun createSection(name: String): String? = try {
        _client.value?.createSection(name)
    } catch (e: Exception) {
        Log.w("Nia", "section failed", e)
        null
    }
    fun renameSection(id: String, name: String) = attempt("rename section") { _client.value?.renameSection(id, name) }
    fun deleteSection(id: String) = attempt("delete section") { _client.value?.deleteSection(id) }

    fun row(id: String): SessionRow? = _client.value?.sessionRow(id)

    /** Delete for good (the desktop's "Delete session"). */
    fun delete(id: String) = attempt("delete") {
        _client.value?.deleteSession(id)
        drafts.save(id, "")
        refreshWorkspace()
    }

    /** A device's name ("MacBook Pro"), or a stand-in. */
    fun deviceName(deviceId: String): String =
        _workspace.value?.devices?.firstOrNull { it.id == deviceId }?.name ?: "its computer"

    // ── companions (side chats, subagents, terminals) ──────────────────────

    /** Pages opened in the browser that hand back through a `nia://` link. */
    val browser = BrowserReturns()

    /** Every chat's terminals (shells on their hosts). */
    val terminals = TerminalStore(app) { _client.value }

    /** A session's side chats, newest first (the chats its agent delegated to are its subagents instead). */
    fun sideChats(chatId: String): List<SessionRow> =
        sh.nia.android.ui.sideChatsOf(_client.value?.childSessions(chatId).orEmpty())

    /** Stop a chat's turn (a delegated subagent's Stop) through its own session, let go after. */
    fun interruptChat(chatId: String) {
        val client = _client.value ?: return
        try {
            val handle = client.session(chatId) ?: client.openSession(chatId)
            try {
                handle.interrupt()
            } finally {
                handle.close()
            }
        } catch (e: Exception) {
            Log.w("Nia", "interrupt failed", e)
            toast("Couldn't stop it")
        }
    }

    /** The subagents a session's agent spawned (its open transcript), then the chats it delegated to. */
    fun sessionSubagents(chatId: String): List<uniffi.nia_core.SubagentRow> {
        val client = _client.value ?: return emptyList()
        if ("--sub--" in chatId) return emptyList()
        val handle = client.session(chatId) ?: runCatching { client.openSession(chatId) }.getOrNull()
        return handle?.subagents().orEmpty()
    }

    /**
     * Side chats started here that nothing has been sent in yet: closed
     * unused, they go (the desktop only writes one at its first send). Kept
     * across launches, so one left open when the app was killed goes too.
     */
    private var freshSideChats: Set<String> = settings.getStringSet("freshSideChats", emptySet())!!.toSet()
        set(value) {
            field = value
            settings.edit().putStringSet("freshSideChats", value).apply()
        }

    fun isFreshSideChat(id: String) = id in freshSideChats
    fun forgetFreshSideChat(id: String) { freshSideChats = freshSideChats - id }

    /** Chats with a session screen up (the sweep leaves those alone). */
    val openChats = HashSet<String>()

    /** Fresh side chats nobody has open: empty a minute on, they go; one that got a message is just a side chat now. */
    private fun sweepFreshSideChats() {
        if (freshSideChats.isEmpty()) return
        val now = System.currentTimeMillis()
        for (id in freshSideChats) {
            val row = row(id) ?: continue
            if (row.preview != null) {
                forgetFreshSideChat(id)
            } else if (id !in openChats && now - row.createdAtMs > 60_000) {
                forgetFreshSideChat(id)
                delete(id)
            }
        }
    }

    /** A fresh side chat under `parentId`; null when it couldn't be made. */
    fun createSideChat(parentId: String): String? = try {
        _client.value?.createSideChat(parentId)?.also {
            freshSideChats = freshSideChats + it
            refreshWorkspace()
        }
    } catch (e: Exception) {
        Log.w("Nia", "side chat failed", e)
        null
    }

    /** Fork `sourceId` into a side chat (its host copies the conversation). */
    suspend fun forkSideChat(sourceId: String): String {
        val client = _client.value ?: throw uniffi.nia_core.CoreException.Closed()
        return client.forkSideChat(sourceId).also { refreshWorkspace() }
    }

    /** Open composers by chat: text handed to a chat (terminal output) lands in its draft. */
    val composerSinks = HashMap<String, (String) -> Unit>()

    /** Text into a chat's composer, after what's there (or its saved draft when it isn't open). */
    fun appendToComposer(chatId: String, text: String) {
        composerSinks[chatId]?.let { return it(text) }
        val draft = drafts.load(chatId)
        drafts.save(chatId, if (draft.isEmpty()) text else draft + "\n" + text)
    }

    /** Create the chat and send its first message. */
    fun createSession(draft: NewSessionDraft, text: String, attachments: List<uniffi.nia_core.OutgoingAttachment> = emptyList()): String? {
        val client = _client.value ?: return null
        // A draft saved by an older build may name a project that no longer
        // exists here (a Cloud project): treat it as no project rather than
        // sending the chat to a space the host will refuse.
        val project = _workspace.value?.projects?.firstOrNull { it.id == draft.projectId && !it.isCloud }
        val target = when {
            project != null -> SessionTarget.Project(project.id)
            draft.hostId != null -> SessionTarget.Projectless(draft.hostId)
            else -> return null
        }
        val config = ChatConfig(draft.harness, draft.model, draft.effort, emptyMap(), SandboxLevel.WORKSPACE_WRITE)
        return try {
            val chatId = client.createSession(NewSession(target, config, if (draft.worktree) null else draft.branch, null, null))
            val handle = client.openSession(chatId)
            val worktree = if (draft.worktree && project != null) WorktreeSpec(project.path, draft.branch ?: "HEAD", project.id) else null
            handle.send(SendRequest(text, attachments, worktree, BusyPolicy.QUEUE))
            noteDeliveryActivity()
            refreshWorkspace()
            chatId
        } catch (e: Exception) {
            Log.w("Nia", "create session failed", e)
            null
        }
    }
}

/** Past [DeliveryService]'s 25 s, so a message sent just before leaving goes first. */
private const val REST_AFTER_MS = 30_000L
private const val REST_RECHECK_MS = 60_000L

/** A snackbar raised from anywhere in the app. */
class Toast(val message: String, val action: String? = null, val run: (() -> Unit)? = null)

/** A Group by Project bucket: checkouts of one repository, or a device's home. */
data class ProjectGroup(val id: String, val name: String, val sessions: List<SessionRow>)

/**
 * Like the desktop's project grouping: checkouts of one repository share a
 * group (named for its representative), project-less sessions group per
 * device. Groups and rows keep the incoming recency order.
 */
fun projectGroups(rows: List<SessionRow>, projects: List<ProjectView>): List<ProjectGroup> {
    val byId = HashMap<String, ProjectView>()
    for (p in projects) byId.putIfAbsent(p.id, p)
    val groups = LinkedHashMap<String, Pair<String, MutableList<SessionRow>>>()
    for (row in rows) {
        val ref = row.project
        val (id, name) = if (ref != null) {
            val project = byId[ref.id]
            ("project:" + (project?.groupKey ?: ref.id)) to (project?.groupName ?: ref.name)
        } else {
            ("home:" + row.deviceId) to (row.deviceName?.let { "Home · $it" } ?: "Home")
        }
        groups.getOrPut(id) { name to mutableListOf() }.second.add(row)
    }
    return groups.map { (id, v) -> ProjectGroup(id, v.first, v.second) }
}

/** The new-session page's options (kept across launches). */
data class NewSessionDraft(
    val projectId: String? = null,
    val hostId: String? = null,
    val harness: String = "claude-code",
    val model: String? = null,
    val effort: String? = null,
    val branch: String? = null,
    val worktree: Boolean = false,
)

/** A user-facing line for a core call that failed. */
fun exceptionMessage(e: Throwable): String = when (e) {
    is uniffi.nia_core.CoreException.Closed -> "You're signed out."
    is uniffi.nia_core.CoreException.NotFound -> e.reason
    is uniffi.nia_core.CoreException.InvalidArgument -> e.reason
    is uniffi.nia_core.CoreException.HostUnavailable -> e.reason
    is uniffi.nia_core.CoreException.Unsupported -> e.reason
    is uniffi.nia_core.CoreException.HostException -> e.reason
    is uniffi.nia_core.CoreException.Network -> e.reason
    is uniffi.nia_core.CoreException.Auth -> e.reason
    is uniffi.nia_core.CoreException.Storage -> e.reason
    is uniffi.nia_core.CoreException.NotImplemented -> e.reason
    is uniffi.nia_core.CoreException.Internal -> e.reason
    else -> e.message ?: "Something went wrong."
}

/**
 * Pages opened in the browser that come back through a `nia://` link (a
 * provider's sign-in on a device): tells a waiting flow whether the browser
 * returned through its link or was just closed.
 */
class BrowserReturns {
    /** `nia://…` links the app was opened with (not the account callback). */
    val links = MutableSharedFlow<Uri>(extraBufferCapacity = 8)
    /** The app came back to the foreground. */
    val resumes = MutableSharedFlow<Unit>(extraBufferCapacity = 8)

    /** Open `url` in a Custom Tab. */
    fun open(context: Context, url: String) {
        androidx.browser.customtabs.CustomTabsIntent.Builder().setShowTitle(true).build().launchUrl(context, Uri.parse(url))
    }

    /**
     * Open `url` and wait until the user is back: true when the browser came
     * back through a `nia://<host>` link, false when it was closed (the
     * app resumed with no link).
     */
    suspend fun browse(context: Context, url: String, host: String): Boolean = coroutineScope {
        val returned = CompletableDeferred<Boolean>()
        val link = launch { links.first { it.host == host }; returned.complete(true) }
        val resume = launch {
            resumes.first()
            // The link (if any) is delivered just before the resume.
            delay(900)
            returned.complete(false)
        }
        open(context, url)
        val result = returned.await()
        link.cancel()
        resume.cancel()
        result
    }

    /** Like [browse], but also done when `finished` completes first (the server saw the sign-in). */
    suspend fun <T> browseUntil(context: Context, url: String, host: String, finished: suspend () -> T): T? = coroutineScope {
        val work = async { runCatching { finished() } }
        val closed = async { !browse(context, url, host) }
        // Wait for whichever lands first; a closed browser gives the server a moment to catch up.
        while (!work.isCompleted && !closed.isCompleted) delay(100)
        if (closed.isCompleted && closed.await() && !work.isCompleted) {
            withTimeoutOrNull(4_000) { work.await() }?.getOrThrow() ?: run {
                work.cancel()
                null
            }
        } else {
            closed.cancel()
            work.await().getOrThrow()
        }
    }

    companion object {
        /** Where a provider sign-in sends the browser once it's done. */
        const val SIGNED_IN = "nia://signed-in"
    }
}
