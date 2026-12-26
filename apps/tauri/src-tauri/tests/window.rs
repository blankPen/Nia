// Run on the OS main thread and verify the same root in each delivery mode.
use std::time::Duration;
use tauri::Manager;

fn main() {
    if std::env::var_os("NIA_PREVIEW_TEST_ENGINE").is_some() {
        tauri::async_runtime::block_on(async {
            let fixture = fixture();
            seed_history(fixture.data_dir());
            seed_tool_activity(fixture.data_dir());
            let helper =
                std::path::PathBuf::from(std::env::var_os("NIA_PREVIEW_TEST_ENGINE").unwrap());
            let connection = fixture
                .connect_or_start(&helper)
                .await
                .expect("start fixture");
            for (id, title) in [
                ("preview-build", "Fix the preview build"),
                ("preview-docs", "Write the preview docs"),
                ("preview-history", "Review stored history"),
                ("preview-tools", "Review tool activity"),
                ("preview-approval", "Review an approval"),
                ("preview-questions", "Answer agent questions"),
            ] {
                connection
                    .rpc
                    .call(
                        nia_rpc::methods::MUTATE,
                        serde_json::json!({
                            "op": "createChat", "chatId": id, "deviceId": connection.info.device_id,
                            "config": {"harness": "mock", "sandbox":"workspace-write"}
                        }),
                    )
                    .await
                    .expect("create fixture session");
                connection
                    .rpc
                    .call(
                        nia_rpc::methods::MUTATE,
                        serde_json::json!({
                            "op": "renameChat", "chatId": id, "title": title,
                        }),
                    )
                    .await
                    .expect("name fixture session");
            }
            queue_message(
                &connection,
                fixture.data_dir(),
                "preview-docs",
                "preview-message",
                "Preview stored message",
                nia_proto::AccessMode::FullAccess,
            )
            .await
            .expect("queue fixture message");
            let bot = connection
                .rpc
                .call(
                    nia_rpc::methods::CREATE_BOT,
                    serde_json::json!({
                        "name": "Preview Keeper", "soul": "An isolated test Bot", "harness": "mock",
                        "projects": [{"spaceId":"fixture", "alias":"fixture", "checkout":"shared"}],
                    }),
                )
                .await
                .expect("write fixture Bot");
            connection
                .rpc
                .call(
                    nia_rpc::methods::UPDATE_BOT,
                    serde_json::json!({
                        "botId": bot["id"], "paused": true,
                    }),
                )
                .await
                .expect("pause fixture Bot");
            connection.rpc.call(nia_rpc::methods::CREATE_TICKET, serde_json::json!({
                "botId": bot["id"], "title":"Preview ticket", "request":"Test the desktop bridge",
            })).await.expect("write fixture ticket");
        });
    }
    let app = nia_desktop::builder()
        .build(tauri::generate_context!())
        .expect("build preview");
    app.run(|app, event| {
        if matches!(event, tauri::RunEvent::Ready) {
            probe(app);
        }
    });
}

fn seed_history(data: &std::path::Path) {
    use nia_doc::{MessagePart, MessageRole, SessionDoc, SessionMessageEntry};
    let doc = SessionDoc::init("preview-history").expect("history document");
    for index in 1..=240 {
        doc.push_message(&SessionMessageEntry {
            id: format!("history-{index}"),
            role: if index % 2 == 0 {
                MessageRole::Assistant
            } else {
                MessageRole::User
            },
            parts: vec![MessagePart::Text {
                id: "text".into(),
                text: format!("Stored history entry {index}"),
            }],
            created_at: index,
            device_id: "fixture".into(),
            status: None,
            continuation_of: None,
            duration_ms: None,
        })
        .expect("write a history row");
    }
    let store = nia_sync::DocsStore::open(data.join("orgs/dev-org/dev-user")).expect("test store");
    store
        .save_snapshot_with_cursor(
            "preview-history",
            &doc.export_snapshot().expect("history snapshot"),
            0,
            2,
        )
        .expect("persist history snapshot");
}

fn seed_tool_activity(data: &std::path::Path) {
    let doc = nia_doc::SessionDoc::init("preview-tools").expect("tool activity document");
    let entry = serde_json::from_value(serde_json::json!({
        "id": "activity-reply", "role": "assistant", "createdAt": 1, "deviceId":"fixture",
        "status": "complete", "parts": [
            { "kind": "text", "id": "before", "text": "I checked the preview." },
            { "kind": "tool", "id": "verify", "call": {"kind":"exec", "command":"cargo test -p preview\n"},
                "resolved": true, "output": "Preview check passed", "exitCode": 0, "outputTruncated": true, "outputLines": 30 },
            { "kind": "tool", "id": "file", "call": {"kind":"readFile", "path":"/tmp/preview.rs"},
                "resolved": true, "isError": true, "output": "File was not available" },
            { "kind": "tool", "id": "edit", "call": {"kind":"editFile", "path":"/tmp/layout.ts"},
                "resolved": true, "diff": {"path":"/tmp/layout.ts", "oldText":"const panel = 'old';\n",
                    "newText":"const panel = 'new';\n"} },
            { "kind": "tool", "id": "private", "call": {"kind":"exec", "command":"fixture-hidden-command"},
                "resolved": true, "privacySuppressed": true, "output": "fixture-hidden-output", "exitCode": 32 },
            { "kind": "text", "id": "after", "text": "The tool checks finished." }
        ]
    })).expect("tool activity entry");
    doc.push_message(&entry).expect("write tool activity");
    let store = nia_sync::DocsStore::open(data.join("orgs/dev-org/dev-user")).expect("test store");
    store
        .save_snapshot_with_cursor(
            "preview-tools",
            &doc.export_snapshot().expect("tool activity snapshot"),
            0,
            2,
        )
        .expect("persist tool activity snapshot");
}

fn probe(app: &tauri::AppHandle) {
    let window = app.get_webview_window("main").expect("primary window");
    window.hide().unwrap();
    let secondary = tauri::WebviewWindowBuilder::new(
        app,
        "secondary-preview",
        tauri::WebviewUrl::App("index.html".into()),
    )
    .visible(false)
    .build()
    .expect("secondary preview window");
    let handle = app.clone();
    std::thread::spawn(move || {
        let preview = std::env::var("NIA_EXPECT_PREVIEW").ok();
        let engine = std::env::var("NIA_PREVIEW_TEST_ENGINE").is_ok();
        if !secondary_is_restricted(&secondary) {
            eprintln!("Secondary preview window did not refuse main-window IPC");
            finish(&handle, 1);
            return;
        }
        let mut restarted = false;
        for _ in 0..300 {
            let correct_origin = window.url().is_ok_and(|url| match &preview {
                Some(expected) => url.as_str().split('#').next() == Some(expected.as_str()),
                None => url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost"),
            });
            if !correct_origin {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let query = if restarted {
                r#"[...document.querySelectorAll('button')].some(button => button.textContent === 'Fresh snapshot')"#
            } else if engine {
                r#"(() => {
                    if (!window.previewLayoutObserved) {
                        window.previewLayoutObserved = true;
                        window.addEventListener('error', event => {
                            if (event.message?.startsWith('ResizeObserver loop')) window.previewLayoutError = true;
                        });
                    }
                    if (window.previewLayoutError) return 'layout-error';
                    const press = (name) => {
                        const button = [...document.querySelectorAll('button')].find(button =>
                            (button.getAttribute('aria-label') ?? button.textContent) === name);
                        if (!button) return false;
                        button.click();
                        return true;
                    };
                    const session = (title) => [...document.querySelectorAll('nav[aria-label="Sessions"] a')]
                        .find(link => link.textContent === title);
                    const attach = (name, fill) => {
                        const picker = document.querySelector('input[type="file"][aria-label="Attach files"]');
                        if (!picker) return false;
                        const files = new DataTransfer();
                        files.items.add(new File([new Uint8Array(120000).fill(fill)], name, { type: 'text/plain' }));
                        picker.files = files.files;
                        picker.dispatchEvent(new Event('change', { bubbles: true }));
                        return true;
                    };
                    const docs = 'Write the preview docs';
                    const build = 'Fix the preview build';
                    const phase = window.previewSessionStep ?? 0;
                    const heading = (title) => [...document.querySelectorAll('h1')].some(h => h.textContent === title);
                    const transcriptNode = document.querySelector('[aria-label="Transcript"]');
                    const transcript = transcriptNode?.textContent ?? '';
                    const historyPhase = window.previewHistoryStep ?? 0;
                    if (historyPhase === 0) {
                        const link = session('Review stored history');
                        if (link) { link.click(); window.previewHistoryStep = 1 }
                        return false;
                    }
                    if (historyPhase === 1) {
                        if (!heading('Review stored history') || !transcript.includes('Stored history entry 240')) return false;
                        transcriptNode.scrollTop = 0;
                        window.previewHistoryStep = 2;
                        return false;
                    }
                    if (historyPhase === 2) {
                        const rows = [...transcriptNode.querySelectorAll('article')];
                        if (!rows.some(row => row.textContent === 'Stored history entry 1')) {
                            transcriptNode.scrollTop = 0;
                            return false;
                        }
                        if (rows.length >= 40) return false;
                        if (!press('Jump to latest')) return false;
                        window.previewHistoryStep = 3;
                        return false;
                    }
                    if (historyPhase === 3) {
                        if (!transcript.includes('Stored history entry 240')) return false;
                        window.previewHistoryStep = 4;
                    }
                    const toolsPhase = window.previewToolsStep ?? 0;
                    if (toolsPhase === 0) {
                        const link = session('Review tool activity');
                        if (link) { link.click(); window.previewToolsStep = 1 }
                        return false;
                    }
                    if (toolsPhase === 1) {
                        if (!heading('Review tool activity') || !transcript.includes('The tool checks finished.')) return false;
                        const group = transcriptNode.querySelector('[aria-label="Tool activity"] [aria-expanded="false"]');
                        if (!group || /fixture-hidden-/.test(transcript)) return false;
                        group.click();
                        window.previewToolsStep = 2;
                        return false;
                    }
                    if (toolsPhase === 2) {
                        const exec = [...transcriptNode.querySelectorAll('button')].find(button => button.textContent.includes('cargo test -p preview'));
                        const edit = [...transcriptNode.querySelectorAll('button')].find(button => button.textContent.includes('layout.ts'));
                        if (!exec || !edit || !transcript.includes('preview.rs') || /fixture-hidden-/.test(transcript)) return false;
                        exec.click();
                        edit.click();
                        window.previewToolsStep = 3;
                        return false;
                    }
                    if (toolsPhase === 3) {
                        const diff = transcriptNode.querySelector('pre[aria-label="File diff"]')?.textContent;
                        if (!transcript.includes('Preview check passed') || !transcript.includes('Exit code 0') || /fixture-hidden-/.test(transcript)
                            || !diff?.includes("+const panel = 'new';") || !diff.includes("-const panel = 'old';")) return false;
                        if (!press('Show all 30 lines')) return false;
                        window.previewToolsStep = 4;
                        return false;
                    }
                    if (toolsPhase === 4) {
                        if (!transcript.includes("The rest of this output wasn't kept.") || !transcript.includes('Preview check passed')) return false;
                        window.previewToolsStep = 5;
                        return 'queue-tool-output';
                    }
                    if (toolsPhase === 5) {
                        const reply = [...transcriptNode.querySelectorAll('article')].find(row => row.textContent.includes('Fixture command finished.'));
                        const group = reply?.querySelector('[aria-label="Tool activity"] [aria-expanded="false"]');
                        if (!group) return false;
                        group.click();
                        window.previewToolsStep = 6;
                        return false;
                    }
                    if (toolsPhase === 6) {
                        const command = [...transcriptNode.querySelectorAll('button')].find(button => button.textContent.includes('printf'));
                        if (!command || command.getAttribute('aria-expanded') !== 'false') return false;
                        command.click();
                        window.previewToolsStep = 7;
                        return false;
                    }
                    if (toolsPhase === 7) {
                        const reply = [...transcriptNode.querySelectorAll('article')].find(row => row.textContent.includes('Fixture command finished.'));
                        const more = [...(reply?.querySelectorAll('button') ?? [])].find(button => button.textContent === 'Show all 30 lines');
                        if (!more || !reply.textContent.includes('Fixture output line 30') || reply.textContent.includes('Fixture output line 01')) return false;
                        more.click();
                        window.previewToolsStep = 8;
                        return false;
                    }
                    if (toolsPhase === 8) {
                        const output = [...transcriptNode.querySelectorAll('pre[aria-label="Tool output"]')]
                            .find(pre => pre.textContent.startsWith('Fixture output line 01'));
                        if (!output?.textContent.includes('Fixture output line 30')) return false;
                        window.previewToolsStep = 9;
                    }
                    const inputPhase = window.previewInputStep ?? 0;
                    const approval = document.querySelector('[aria-label="Agent approval"]');
                    const question = document.querySelector('[aria-label="Agent question"]');
                    if (inputPhase === 0) {
                        const link = session('Review an approval');
                        if (!link) return false;
                        link.click();
                        window.previewInputStep = 1;
                        return 'queue-deny-approval';
                    }
                    if (inputPhase === 1) {
                        if (!approval?.textContent.includes('cargo test --workspace') || !press('Deny')) return false;
                        window.previewInputStep = 2;
                        return false;
                    }
                    if (inputPhase === 2) {
                        if (approval || !transcript.includes("Understood, I won't run it.")) return false;
                        window.previewInputStep = 3;
                        return 'queue-allow-approval';
                    }
                    if (inputPhase === 3) {
                        if (!approval?.textContent.includes('Run this command?') || !press('Allow')) return false;
                        window.previewInputStep = 4;
                        return false;
                    }
                    if (inputPhase === 4) {
                        if (approval || !transcript.includes('All 128 tests pass.')) return false;
                        session('Answer agent questions').click();
                        window.previewInputStep = 5;
                        return false;
                    }
                    if (inputPhase === 5) {
                        if (!heading('Answer agent questions')) return false;
                        const draft = document.querySelector('textarea[aria-label="Message"]');
                        if (!draft || draft.disabled) return false;
                        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(draft, 'Keep my unsent draft');
                        draft.dispatchEvent(new Event('input', { bubbles: true }));
                        window.previewInputStep = 6;
                        return 'queue-questions';
                    }
                    if (inputPhase === 6) {
                        if (!question?.textContent.includes('Which sync strategy') || !press('Event-driven fold with coalesced commits')) return false;
                        window.previewInputStep = 7;
                        return false;
                    }
                    if (inputPhase === 7) {
                        if (!question?.textContent.includes('Which suites')) return false;
                        if (!press('Unit tests') || !press('Golden screenshots')) return false;
                        window.previewInputStep = 8;
                        return false;
                    }
                    if (inputPhase === 8) {
                        if (question?.querySelectorAll('[aria-checked="true"]').length !== 2 || !press('Submit')) return false;
                        window.previewInputStep = 9;
                        return false;
                    }
                    if (inputPhase === 9) {
                        const draft = document.querySelector('textarea[aria-label="Message"]');
                        if (question || draft?.value !== 'Keep my unsent draft'
                            || !transcript.includes('Locked in: Event-driven fold with coalesced commits, Unit tests, Golden screenshots')) return false;
                        window.previewInputStep = 10;
                    }
                    if (phase === 0) {
                        const link = session(docs);
                        if (link) { link.click(); window.previewSessionStep = 1 }
                        return false;
                    }
                    if (phase === 1 && heading(docs) && transcript.includes('Preview stored message')) {
                        window.previewSessionStep = 2;
                        return 'queue-live-message';
                    }
                    if (phase === 2 && transcript.includes('Preview live message')) {
                        const message = [...document.querySelectorAll('[aria-label="Transcript"] article[data-role="user"]')]
                            .find(row => row.textContent.includes('Preview live message'));
                        if (message?.querySelector('h3')?.textContent !== 'Review outline'
                            || message.querySelector('strong')?.textContent !== 'first step'
                            || message.querySelector('ol')?.start !== 3
                            || message.querySelector('table td')?.textContent !== 'Ready'
                            || !message.querySelector('blockquote')?.textContent.includes('A quoted note')
                            || message.querySelector('[data-preview-markup]')
                            || !message.textContent.includes('<em data-preview-markup="1">')) return false;
                        session(build).click();
                        window.previewSessionStep = 3;
                        return false;
                    }
                    if (phase === 3 && heading(build) && transcript.includes('No messages yet.')
                        && !transcript.includes('Preview live message')) {
                        session(docs).click();
                        window.previewSessionStep = 4;
                        return false;
                    }
                    if (phase === 4 && heading(docs) && transcript.includes('Preview live message')) {
                        const input = document.querySelector('textarea[aria-label="Message"]');
                        if (!input || input.disabled) return false;
                        if (!attach('preview-report.txt', 65)) return false;
                        const value = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
                        value.set.call(input, 'Sent from the Tauri composer');
                        input.dispatchEvent(new Event('input', { bubbles: true }));
                        window.previewSessionStep = 5;
                        return false;
                    }
                    if (phase === 5) {
                        const send = document.querySelector('button[aria-label="Send"]');
                        if (!send || send.disabled) return false;
                        send.click();
                        window.previewSessionStep = 6;
                        return false;
                    }
                    if (phase === 6) {
                        if (!heading(docs) || !transcript.includes('Sent from the Tauri composer')) return false;
                        const sent = [...document.querySelectorAll('[aria-label="Transcript"] article[data-role="user"]')]
                            .filter(row => row.textContent.includes('Sent from the Tauri composer') && row.textContent.includes('preview-report.txt'));
                        if (sent.length !== 1 || document.querySelector('textarea[aria-label="Message"]')?.value !== '')
                            return false;
                        const newChat = [...document.querySelectorAll('a')].find(link => link.textContent === 'New chat');
                        if (!newChat) return false;
                        newChat.click();
                        window.previewSessionStep = 7;
                        return false;
                    }
                    if (phase === 7) {
                        const input = document.querySelector('textarea[aria-label="Message"]');
                        const provider = document.querySelector('select[aria-label="Agent"]');
                        if (!heading('New chat') || !input || input.disabled ||
                            !provider?.querySelector('option[value="mock"]')) return false;
                        provider.value = 'mock';
                        provider.dispatchEvent(new Event('change', { bubbles: true }));
                        const value = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
                        value.set.call(input, '/stream 9');
                        input.dispatchEvent(new Event('input', { bubbles: true }));
                        window.previewSessionStep = 8;
                        return false;
                    }
                    if (phase === 8) {
                        const send = document.querySelector('button[aria-label="Send"]');
                        if (!send || send.disabled) return false;
                        send.click();
                        window.previewSessionStep = 9;
                        return false;
                    }
                    if (phase === 9 && location.hash.startsWith('#/session/')
                        && transcript.includes('/stream 9')) {
                        const input = document.querySelector('textarea[aria-label="Message"]');
                        if (!input || input.disabled || input.value !== '') return false;
                        if (!attach('queued-report.txt', 66)) return false;
                        const value = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
                        value.set.call(input, 'Wait behind the active turn');
                        input.dispatchEvent(new Event('input', { bubbles: true }));
                        window.previewSessionStep = 10;
                        return false;
                    }
                    if (phase === 10) {
                        const send = document.querySelector('button[aria-label="Send"]');
                        if (!send || send.disabled) return false;
                        send.click();
                        window.previewSessionStep = 11;
                        return false;
                    }
                    const waitingRows = [...document.querySelectorAll('[aria-label="Waiting messages"] li')];
                    const queuedButton = (row, label) => [...(row?.querySelectorAll('button') ?? [])]
                        .find(button => (button.getAttribute('aria-label') ?? button.textContent) === label);
                    const original = waitingRows.find(row => row.textContent.includes('Wait behind the active turn'));
                    const second = waitingRows.find(row => row.textContent.includes('Temporary queue item'));
                    if (phase === 11) {
                        if (!original?.textContent.includes('queued-report.txt') || transcript.includes('Wait behind the active turn')) return false;
                        window.previewSessionStep = 12;
                        return 'add-queue-item';
                    }
                    if (phase === 12) {
                        const move = queuedButton(second, 'Move up');
                        if (!move || move.disabled) return false;
                        move.click();
                        window.previewSessionStep = 13;
                        return false;
                    }
                    if (phase === 13) {
                        if (!second || waitingRows[0] !== second) return false;
                        const remove = queuedButton(second, 'Remove');
                        if (!remove || remove.disabled) return false;
                        remove.click();
                        window.previewSessionStep = 14;
                        return false;
                    }
                    if (phase === 14) {
                        const edit = queuedButton(original, 'Edit');
                        if (second || !edit || edit.disabled) return false;
                        edit.click();
                        window.previewSessionStep = 15;
                        return false;
                    }
                    if (phase === 15) {
                        const edit = document.querySelector('textarea[aria-label="Edit queued message"]');
                        if (!edit || edit.value !== 'Wait behind the active turn') return false;
                        const value = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
                        value.set.call(edit, 'Edited during the active turn');
                        edit.dispatchEvent(new Event('input', { bubbles: true }));
                        window.previewSessionStep = 16;
                        return 'wait-for-queue-turn-end';
                    }
                    if (phase === 16) {
                        // The host is idle. The draft lease must still pin this row.
                        if (!original || transcript.includes('Wait behind the active turn')) return false;
                        if (!transcriptNode?.querySelector('article[data-role="assistant"] pre code')?.textContent.includes('function invoiceTotal')
                            || ![...transcriptNode.querySelectorAll('article[data-role="assistant"] strong')]
                                .some(node => node.textContent === 'monthly')) return false;
                        window.queueChatRoute = location.hash;
                        session(docs).click();
                        window.previewSessionStep = 17;
                        return false;
                    }
                    if (phase === 17 && heading(docs)) {
                        location.hash = window.queueChatRoute;
                        window.previewSessionStep = 18;
                        return false;
                    }
                    if (phase === 18 && !heading(docs)) {
                        const edit = queuedButton(original, 'Edit');
                        if (!edit || edit.disabled) return false;
                        edit.click();
                        window.previewSessionStep = 19;
                        return false;
                    }
                    if (phase === 19) {
                        const edit = document.querySelector('textarea[aria-label="Edit queued message"]');
                        if (edit?.value !== 'Edited during the active turn') return false;
                        const save = [...document.querySelectorAll('button')].find(button => button.textContent === 'Save to queue');
                        if (!save || save.disabled) return false;
                        save.click();
                        window.previewSessionStep = 20;
                        return false;
                    }
                    if (phase === 20) {
                        const sent = [...document.querySelectorAll('[aria-label="Transcript"] article[data-role="user"]')];
                        if (sent.filter(row => row.textContent.includes('Edited during the active turn') && row.textContent.includes('queued-report.txt')).length === 1
                            && !sent.some(row => ['Wait behind the active turn', 'Temporary queue item'].includes(row.textContent))) {
                            window.previewSessionStep = 21;
                        }
                    }
                    if (window.previewSessionStep !== 21) return false;
                    const step = window.previewProbeStep ?? 0;
                    const actions = ['Preview Keeper', 'Archive issue', 'Archived', 'Restore issue', 'Delete issue'];
                    if (step === actions.length)
                        return document.body.textContent.includes('No issues yet');
                    if (press(actions[step])) window.previewProbeStep = step + 1;
                    return false;
                })()"#
            } else {
                r#"document.querySelector('[data-engine-status="disabled"]')?.textContent.includes('Preview engine is not configured') === true"#
            };
            if let Err(error) = window.eval_with_callback(query, move |result| {
                let _ = tx.send(result);
            }) {
                eprintln!("WebView probe failed: {error}");
                handle.exit(1);
                return;
            }
            let response = rx.recv_timeout(Duration::from_millis(100)).ok();
            if response
                .as_deref()
                .is_some_and(|value| value.trim_matches('"') == "layout-error")
            {
                eprintln!("Transcript sizing triggered a ResizeObserver loop in the WebView");
                finish(&handle, 1);
                return;
            }
            if let Some(
                request @ ("queue-live-message"
                | "queue-tool-output"
                | "queue-deny-approval"
                | "queue-allow-approval"
                | "queue-questions"),
            ) = response.as_deref().map(|value| value.trim_matches('"'))
            {
                if let Err(error) = queue_live_message(request) {
                    eprintln!("Could not queue the live test message for {request}: {error}");
                    finish(&handle, 1);
                    return;
                }
            }
            if let Some(operation @ ("add-queue-item" | "wait-for-queue-turn-end")) =
                response.as_deref().map(|value| value.trim_matches('"'))
            {
                let result = window
                    .url()
                    .map_err(|error| error.to_string())
                    .and_then(|url| {
                        let id = url
                            .fragment()
                            .and_then(|part| part.strip_prefix("/session/"))
                            .ok_or("Missing test session route")?;
                        drive_queue_fixture(id, operation).map_err(|error| error.to_string())
                    });
                if let Err(error) = result {
                    eprintln!("Queue fixture did not complete {operation}: {error}");
                    finish(&handle, 1);
                    return;
                }
            }
            if response.as_deref() == Some("true") {
                if engine && !restarted {
                    if let Err(error) = verify_uploaded_fixtures() {
                        eprintln!("Attachment fixture bytes were not preserved: {error}");
                        finish(&handle, 1);
                        return;
                    }
                    if let Err(error) = restart_and_seed() {
                        eprintln!("Preview recovery failed: {error}");
                        finish(&handle, 1);
                        return;
                    }
                    restarted = true;
                    continue;
                }
                if restarted {
                    println!(
                        "Nia verified history, tool output, questions, approvals, sending, queue edits and Bot recovery"
                    );
                }
                println!("Nia mounted at {:?}", window.url());
                finish(&handle, 0);
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let _ = window.eval_with_callback(
            r#"(() => {
            const transcript = document.querySelector('[aria-label="Transcript"]');
            const rows = [...(transcript?.querySelectorAll('article') ?? [])];
            return {
                history: window.previewHistoryStep,
                tools: window.previewToolsStep,
                input: window.previewInputStep,
                session: window.previewSessionStep,
                bot: window.previewProbeStep,
                route: location.hash,
                mountedRows: rows.length,
                first: rows[0]?.textContent.slice(0, 90),
                last: rows.at(-1)?.textContent.slice(-90),
                alert: document.querySelector('[role="alert"]')?.textContent,
            };
        })()"#,
            move |result| {
                let _ = tx.send(result);
            },
        );
        eprintln!(
            "Desktop preview flow did not finish at {:?}, expected origin {preview:?}, view {:?}",
            window.url(),
            rx.recv_timeout(Duration::from_millis(500)).ok(),
        );
        finish(&handle, 1);
    });
}

fn verify_uploaded_fixtures() -> Result<(), Box<dyn std::error::Error>> {
    let files = fixture().data_dir().join("orgs/dev-org/dev-user/uploads");
    for (name, fill) in [("preview-report.txt", 65), ("queued-report.txt", 66)] {
        let file = std::fs::read_dir(&files)?.collect::<Result<Vec<_>, _>>()?.into_iter()
            .find(|entry| entry.file_name().to_string_lossy().ends_with(&format!("-{name}")))
            .ok_or_else(|| format!("missing attachment {name}"))?;
        let bytes = std::fs::read(file.path())?;
        if bytes.len() != 120_000 || bytes.iter().any(|&byte| byte != fill) {
            return Err(format!("corrupted attachment {name}").into());
        }
    }
    Ok(())
}

fn fixture() -> nia_desktop::engine::PreviewProfile {
    nia_desktop::engine::PreviewProfile::prepare(
        &std::path::PathBuf::from(std::env::var_os("NIA_PREVIEW_ROOT").unwrap()),
        "new",
        std::env::var("NIA_PREVIEW_PORT").unwrap().parse().unwrap(),
        &std::path::PathBuf::from(std::env::var_os("NIA_PREVIEW_TEMPLATES").unwrap()),
    )
    .unwrap()
}

fn finish(handle: &tauri::AppHandle, result: i32) {
    if std::env::var_os("NIA_PREVIEW_TEST_ENGINE").is_some() {
        let profile = fixture();
        let stopped = tauri::async_runtime::block_on(async {
            if let Ok(connection) = profile.connect().await {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    connection
                        .rpc
                        .call(nia_rpc::methods::STOP_ENGINE, serde_json::json!({})),
                )
                .await;
                return tokio::time::timeout(Duration::from_secs(6), connection.rpc.closed())
                    .await
                    .is_ok();
            }
            true
        });
        if !stopped {
            handle.exit(1);
            return;
        }
    }
    handle.exit(result);
}

fn restart_and_seed() -> Result<(), Box<dyn std::error::Error>> {
    use nia_rpc::{ipc_auth, methods};
    use serde_json::json;
    use tokio::time::{sleep, timeout};
    let profile = fixture();
    tauri::async_runtime::block_on(async {
        let connection = profile
            .connect()
            .await
            .map_err(|_| "preview disconnected before restart")?;
        let tickets = timeout(
            Duration::from_secs(3),
            connection.rpc.call(methods::LIST_TICKETS, json!({})),
        )
        .await??;
        if tickets != json!([]) {
            return Err("ticket deletion did not persist".into());
        }
        let token_path = ipc_auth::token_path(profile.data_dir());
        let previous_token = ipc_auth::read_token(&token_path)?;
        timeout(
            Duration::from_secs(3),
            connection.rpc.call(methods::STOP_ENGINE, json!({})),
        )
        .await??;
        timeout(Duration::from_secs(6), connection.rpc.closed()).await?;
        let restarted = timeout(Duration::from_secs(12), async {
            loop {
                if let Ok(Some(token)) = ipc_auth::read_token(&token_path) {
                    if Some(token) != previous_token {
                        if let Ok(connection) = profile.connect().await {
                            break connection;
                        }
                    }
                }
                sleep(Duration::from_millis(60)).await;
            }
        })
        .await?;
        timeout(Duration::from_secs(3), restarted.rpc.call(methods::CREATE_BOT, json!({
            "name": "Fresh snapshot", "soul": "A test Bot created after restart", "harness": "mock",
        }))).await??;
        Ok(())
    })
}

fn secondary_is_restricted(window: &tauri::WebviewWindow) -> bool {
    for _ in 0..80 {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if window.eval_with_callback(r#"
            (() => {
                if (!document.querySelector('main') || !window.__TAURI_INTERNALS__) return 'loading';
                if (!window.previewCheck) {
                    window.previewCheck = 'waiting';
                    window.__TAURI_INTERNALS__.invoke('engine_status').then(
                        () => { window.previewCheck = 'granted' },
                        error => {
                            window.previewCheck = String(error).includes('not allowed') ? 'denied' : 'ipc-error';
                        },
                    );
                }
                return window.previewCheck;
            })()
        "#, move |result| { let _ = tx.send(result); }).is_err() {
            return false;
        }
        if let Ok(result) = rx.recv_timeout(Duration::from_millis(100)) {
            match result.trim_matches('"') {
                "denied" => return true,
                "granted" | "ipc-error" => return false,
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

async fn queue_message(
    connection: &nia_desktop::engine::Connection,
    directory: &std::path::Path,
    chat_id: &str,
    message_id: &str,
    message: &str,
    access: nia_proto::AccessMode,
) -> Result<(), nia_rpc::RpcError> {
    connection.rpc.call(nia_rpc::methods::QUEUE_COMMAND, serde_json::json!({
        "chatId": chat_id,
        "command": {
            "kind": "run", "messageId": message_id,
            "request": {"prompt": message, "harness": "mock", "cwd": directory, "sandbox": "workspace-write", "access": access}
        }
    })).await?;
    Ok(())
}

fn queue_live_message(request: &str) -> Result<(), Box<dyn std::error::Error>> {
    let profile = fixture();
    use nia_proto::AccessMode::{FullAccess, Supervised};
    let (chat, id, prompt, access) = match request {
        "queue-tool-output" => (
            "preview-tools",
            "preview-tool-output",
            "/tool-output",
            FullAccess,
        ),
        "queue-deny-approval" => (
            "preview-approval",
            "preview-deny",
            "Review the mock test run",
            Supervised,
        ),
        "queue-allow-approval" => (
            "preview-approval",
            "preview-allow",
            "Review the next mock test run",
            Supervised,
        ),
        "queue-questions" => ("preview-questions", "preview-ask", "/question", FullAccess),
        _ => (
            "preview-docs",
            "preview-live-message",
            concat!(
                "Preview live message\n\n",
                "### Review outline\n\n",
                "3. **first step**\n4. `second step`\n\n",
                "> A quoted note\n\n",
                "| State |\n|---|\n| Ready |\n\n",
                "Literal <em data-preview-markup=\"1\">text</em>."
            ),
            FullAccess,
        ),
    };
    tauri::async_runtime::block_on(async {
        let connection = profile
            .connect()
            .await
            .map_err(|_| "preview disconnected")?;
        tokio::time::timeout(
            Duration::from_secs(4),
            queue_message(&connection, profile.data_dir(), chat, id, prompt, access),
        )
        .await??;
        Ok(())
    })
}

fn drive_queue_fixture(chat_id: &str, operation: &str) -> Result<(), Box<dyn std::error::Error>> {
    use nia_rpc::methods;
    use serde_json::json;
    use tokio::time::timeout;
    let profile = fixture();
    tauri::async_runtime::block_on(async {
        let connection = profile
            .connect()
            .await
            .map_err(|_| "preview disconnected")?;
        if operation == "add-queue-item" {
            timeout(
                Duration::from_secs(4),
                connection.rpc.call(
                    methods::QUEUE_MESSAGE,
                    json!({
                        "chatId":chat_id, "text":"Temporary queue item", "holdForTurnEnd":true,
                    }),
                ),
            )
            .await??;
            return Ok(());
        }
        timeout(Duration::from_secs(13), async {
            let mut statuses = connection
                .rpc
                .subscribe_scoped(methods::WATCH_SESSIONS, json!({}))
                .await?;
            while let Some(item) = statuses.recv().await {
                let sessions: Vec<nia_proto::Session> = serde_json::from_value(item)?;
                if sessions.iter().any(|session| {
                    session.chat_id == chat_id && session.status == nia_proto::SessionStatus::Idle
                }) {
                    return Ok::<(), Box<dyn std::error::Error>>(());
                }
            }
            Err("session status stream ended".into())
        })
        .await??;
        Ok(())
    })
}
