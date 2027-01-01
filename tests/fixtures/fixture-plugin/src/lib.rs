//! Fixture plugin used by the tarpi plugin test suite. Behavior is driven by
//! arguments and a small set of `FIXTURE_*` environment variables so one
//! cdylib can exercise the entire host surface.

use std::collections::HashMap;
use std::time::{Duration, Instant};
use tarpi_plugin::*;

struct Fixture {
    streams: HashMap<String, Vec<GenEvent>>,
    next_stream: u64,
    tick_count: u64,
    ask_counter: u64,
}

fn env_on(name: &str) -> bool {
    std::env::var(name)
        .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

fn env_str(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

impl Plugin for Fixture {
    const ID: &'static str = "org.example.fixture";
    const VERSION: &'static str = "0.1.0";

    fn new() -> Self {
        Self {
            streams: HashMap::new(),
            next_stream: 1,
            tick_count: 0,
            ask_counter: 0,
        }
    }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        if env_on("FIXTURE_INIT_PANIC") {
            panic!("fixture init panic requested");
        }
        if let Some(marker) = env_str("FIXTURE_MARKER") {
            let _ = std::fs::write(&marker, b"fixture-init");
        }
        for hook in [
            "app.start.before",
            "app.start.after",
            "app.ready",
            "app.tick",
            "app.quit.before",
            "session.open.before",
            "session.close.before",
            "composer.submit.before",
            "composer.submit.after",
            "command.before",
            "command.after",
            "action.before",
            "action.after",
            "input.key.capture",
            "input.key.bubble",
            "input.mouse.capture",
            "input.paste.capture",
            "input.resize",
            "message.before",
            "message.after",
            "message.insert.before",
            "message.delete.before",
            "chat.save.before",
            "chat.open.before",
            "chat.render.before",
            "surface.open.before",
            "surface.close.before",
            "theme.resolve",
            "prompt.build.before",
            "prompt.section.system",
            "prompt.lore.select",
            "prompt.history.select",
            "prompt.format",
            "prompt.final",
            "generation.before",
            "generation.request.before",
            "generation.stream.chunk",
            "generation.stream.reasoning",
            "generation.response.before_finish",
            "generation.finish",
            "generation.error",
            "tool.definitions",
            "tool.call.before",
            "tool.result",
            "tool.call.after",
            "lore.select",
            "embedding.embed.before",
            "sync.session.before",
            "sync.round.before",
            "sync.plan",
            "sync.push.before",
            "serve.request.before",
            "connect.before",
            "import_st.before",
            "cli.dispatch.before",
            "service.call.before",
            "bus.emit",
        ] {
            api.register_hook(hook, 0);
        }
        api.register_command(CommandRegistration {
            name: "fixture".into(),
            aliases: vec!["fx".into()],
            description: "Fixture test command".into(),
            usage: Some("/fixture [action] [json]".into()),
            args_schema: json!({"type": "object"}),
            hidden: false,
        });
        api.register_key_action(KeyActionRegistration {
            id: "org.example.fixture:ping".into(),
            label: "Fixture ping".into(),
            default_keys: vec!["alt+p".into()],
            context: "global".into(),
        });
        api.register_layer(LayerRegistration {
            id: "fixture_layer".into(),
            band: LayerBand::Overlay,
            z_index: 1,
            anchor: Anchor::Composer,
            clip: None,
            width: None,
            height: None,
        });
        api.register(Registration::Slot(SlotRegistration {
            slot: "chat.after_messages".into(),
            index: None,
            priority: 0,
        }));
        api.register(Registration::Screen(ScreenRegistration {
            id: "fixture_screen".into(),
            title: "Fixture Screen".into(),
            key_hints: vec!["Esc close".into()],
        }));
        api.register(Registration::Modal(ModalRegistration {
            id: "fixture_modal".into(),
            title: "Fixture Modal".into(),
            fullscreen: false,
        }));
        api.register(Registration::Tool(ToolRegistration {
            name: "fixture_echo".into(),
            description: "Echo arguments from a fixture tool.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"]
            }),
            input_capable: false,
            metadata: json!({"category": "test"}),
        }));
        api.register(Registration::Tool(ToolRegistration {
            name: "fixture_ask".into(),
            description: "Ask the user a question.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"question": {"type": "string"}},
                "required": ["question"]
            }),
            input_capable: true,
            metadata: json!({"interactive": true}),
        }));
        api.register(Registration::EmbeddingProvider(
            EmbeddingProviderRegistration {
                kind: "local_onnx".into(),
                runtime: "fixture".into(),
                label: "Fixture ONNX Runtime".into(),
                description: "Deterministic fixture embedding runtime.".into(),
                fields: vec![],
                capabilities: EmbeddingProviderCapabilities {
                    cpu: true,
                    gpu: true,
                    devices: vec!["cpu".into(), "gpu".into()],
                    device_choice: true,
                },
                implementation: env!("CARGO_PKG_VERSION").into(),
            },
        ));
        api.register(Registration::GenerationBackend(
            GenerationBackendRegistration {
                id: "fixture-backend".into(),
                name: "Fixture Backend".into(),
                description: "Deterministic fixture generation backend.".into(),
                settings_schema: vec![
                    SettingField {
                        key: "endpoint".into(),
                        label: "Endpoint".into(),
                        description: "Fixture endpoint".into(),
                        kind: SettingKind::String,
                        default: json!("http://fixture.invalid"),
                        secret: false,
                        options: vec![],
                        fields: vec![],
                    },
                    SettingField {
                        key: "api_key".into(),
                        label: "API key".into(),
                        description: "Secret field".into(),
                        kind: SettingKind::Secret,
                        default: json!(""),
                        secret: true,
                        options: vec![],
                        fields: vec![],
                    },
                ],
                capabilities: BackendCapabilities {
                    streaming: true,
                    tools: true,
                    list_models: true,
                    probe: true,
                    count_tokens: true,
                },
            },
        ));
        api.register(Registration::SyncProvider(SyncProviderRegistration {
            id: "fixture-sync".into(),
            label: "Fixture Sync".into(),
            description: "In-memory fixture sync provider.".into(),
            capabilities: SyncCapabilities {
                set_scope: true,
                status: true,
                pull: true,
                push: true,
            },
            config_keys: json!({"type": "object", "properties": {"root": {"type": "string"}}}),
            cli_aliases: vec!["fixture-sync".into()],
        }));
        api.register(Registration::SyncCategory(SyncCategoryRegistration {
            category: "data".into(),
            label: "Fixture data".into(),
            clean: true,
            merge: true,
        }));
        api.register(Registration::CliCommand(CliCommandRegistration {
            name: "fixture-cli".into(),
            aliases: vec!["fcli".into()],
            summary: "Fixture plugin CLI command".into(),
            help: "fixture-cli [echo|fail|sleep] [--text TEXT] [--] [passthrough...]".into(),
            args: vec![
                CliArgSpec {
                    name: "text".into(),
                    short: Some('t'),
                    long: Some("text".into()),
                    takes_value: true,
                    required: false,
                    multiple: false,
                    default: Some(json!("hello")),
                    help: "Text to echo".into(),
                    positional: false,
                },
                CliArgSpec {
                    name: "fail".into(),
                    short: None,
                    long: Some("fail".into()),
                    takes_value: false,
                    required: false,
                    multiple: false,
                    default: None,
                    help: "Return a failure exit code".into(),
                    positional: false,
                },
            ],
            globals: vec![],
            passthrough: true,
            interactive: false,
            subcommands: vec!["echo".into(), "fail".into(), "sleep".into()],
        }));
        api.register(Registration::CliCommand(CliCommandRegistration {
            name: "fixture-tui".into(),
            aliases: vec![],
            summary: "Open the fixture plugin screen in a host terminal session".into(),
            help: "fixture-tui: opens fixture_screen; Esc closes.".into(),
            args: vec![],
            globals: vec![],
            passthrough: false,
            interactive: true,
            subcommands: vec![],
        }));
        api.register(Registration::Service(ServiceRegistration {
            name: "echo".into(),
            methods: vec![
                ServiceMethodSpec {
                    name: "echo".into(),
                    request_schema: json!({"type": "object"}),
                    response_schema: json!({"type": "object"}),
                    description: "Echo params".into(),
                },
                ServiceMethodSpec {
                    name: "fail".into(),
                    request_schema: json!({"type": "object"}),
                    response_schema: json!({"type": "object"}),
                    description: "Always error".into(),
                },
                ServiceMethodSpec {
                    name: "sleep".into(),
                    request_schema: json!({"type": "object"}),
                    response_schema: json!({"type": "object"}),
                    description: "Sleep for ms".into(),
                },
            ],
        }));
        api.register_settings(vec![
            SettingField {
                key: "greeting".into(),
                label: "Greeting".into(),
                description: "Greeting text".into(),
                kind: SettingKind::String,
                default: json!("hello"),
                secret: false,
                options: vec![],
                fields: vec![],
            },
            SettingField {
                key: "enabled".into(),
                label: "Enabled".into(),
                description: "Toggle".into(),
                kind: SettingKind::Bool,
                default: json!(true),
                secret: false,
                options: vec![],
                fields: vec![],
            },
            SettingField {
                key: "secret_token".into(),
                label: "Secret".into(),
                description: "Masked secret".into(),
                kind: SettingKind::Secret,
                default: json!(""),
                secret: true,
                options: vec![],
                fields: vec![],
            },
            SettingField {
                key: "retries".into(),
                label: "Retries".into(),
                description: "Integer".into(),
                kind: SettingKind::Integer,
                default: json!(2),
                secret: false,
                options: vec![],
                fields: vec![],
            },
            SettingField {
                key: "mode".into(),
                label: "Mode".into(),
                description: "Enum".into(),
                kind: SettingKind::Enum,
                default: json!("a"),
                secret: false,
                options: vec!["a".into(), "b".into()],
                fields: vec![],
            },
            SettingField {
                key: "advanced".into(),
                label: "Advanced".into(),
                description: "Nested".into(),
                kind: SettingKind::Group,
                default: json!({}),
                secret: false,
                options: vec![],
                fields: vec![SettingField {
                    key: "note".into(),
                    label: "Note".into(),
                    description: "Nested note".into(),
                    kind: SettingKind::String,
                    default: json!(""),
                    secret: false,
                    options: vec![],
                    fields: vec![],
                }],
            },
        ]);
        api.register(Registration::ThemeOverride(ThemeOverrideRegistration {
            token: "accent".into(),
            value: Style {
                fg: Color::Rgb(1, 2, 3),
                bg: Color::Default,
                modifiers: Modifiers::default(),
            },
        }));
        Ok(())
    }

    fn hook(&mut self, api: &mut Api, hook: &str, payload: Value) -> PluginResult<HookOutcome> {
        if env_str("FIXTURE_PANIC_HOOK").is_some_and(|h| h == "all" || h == hook) {
            panic!("fixture hook panic requested for {hook}");
        }
        if let Some(reason) = payload.get("fixture_cancel").and_then(Value::as_str) {
            return Ok(HookOutcome::Cancel {
                reason: reason.to_string(),
            });
        }
        if let Some(replacement) = payload.get("fixture_replace") {
            return Ok(HookOutcome::Changed {
                payload: replacement.clone(),
            });
        }
        if let Some(replacement) = payload.get("fixture_handled") {
            return Ok(HookOutcome::Handled {
                result: replacement.clone(),
            });
        }
        match hook {
            "composer.submit.before" => {
                if let Some(suffix) = env_str("FIXTURE_TRANSFORM_SUBMIT") {
                    let mut p = payload;
                    if let Some(text) = p.get("text").and_then(|t| t.as_str()) {
                        let new = format!("{text}{suffix}");
                        if let Some(obj) = p.as_object_mut() {
                            obj.insert("text".into(), Value::String(new));
                        }
                        return Ok(HookOutcome::Changed { payload: p });
                    }
                }
            }
            "prompt.final" => {
                if let Some(suffix) = env_str("FIXTURE_PROMPT_SUFFIX") {
                    let mut p = payload;
                    let mut changed = false;
                    if let Some(obj) = p.as_object_mut() {
                        if let Some(v) = obj.get_mut("prompt").and_then(|v| v.as_str()).map(str::to_string) {
                            obj.insert("prompt".into(), Value::String(format!("{v}{suffix}")));
                            changed = true;
                        }
                        if let Some(v) = obj.get_mut("text").and_then(|v| v.as_str()).map(str::to_string) {
                            obj.insert("text".into(), Value::String(format!("{v}{suffix}")));
                            changed = true;
                        }
                    }
                    if changed {
                        return Ok(HookOutcome::Changed { payload: p });
                    }
                }
            }
            "generation.stream.chunk" | "generation.stream.reasoning" => {
                if let Some(suffix) = env_str("FIXTURE_CHUNK_SUFFIX") {
                    let mut p = payload;
                    if let Some(obj) = p.as_object_mut() {
                        if let Some(v) = obj.get("text").and_then(|v| v.as_str()).map(str::to_string) {
                            obj.insert("text".into(), Value::String(format!("{v}{suffix}")));
                            return Ok(HookOutcome::Changed { payload: p });
                        }
                    }
                }
            }
            "tool.definitions" => {
                let extra = payload.get("fixture_extra_definition").cloned();
                if let Some(extra) = extra {
                    let mut p = payload;
                    if let Some(obj) = p.as_object_mut() {
                        if let Some(defs) = obj.get_mut("definitions").and_then(|d| d.as_array_mut()) {
                            defs.push(extra);
                            return Ok(HookOutcome::Changed { payload: p });
                        }
                    }
                }
            }
            "command.before" => {
                if env_on("FIXTURE_BLOCK_COMMANDS") {
                    return Ok(HookOutcome::Cancel {
                        reason: "blocked by fixture".into(),
                    });
                }
            }
            "app.tick" => {
                api.log("debug", "fixture tick", json!({"hook": hook}));
            }
            _ => {}
        }
        Ok(HookOutcome::Pass)
    }

    fn command(&mut self, api: &mut Api, name: &str, args: Value) -> PluginResult<Value> {
        let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("echo");
        match action {
            "echo" => Ok(json!({"ok": true, "command": name, "args": args})),
            "error" => Err("fixture command failed".into()),
            "panic" => panic!("fixture command panic requested"),
            "queue" => {
                let ops: Vec<OperationRequest> =
                    serde_json::from_value(args.get("operations").cloned().unwrap_or(json!([])))
                        .map_err(|e| format!("bad operations: {e}"))?;
                api.queue_batch(ops).map_err(|e| e.to_string())
            }
            "queue_one" => {
                let op = args
                    .get("operation")
                    .and_then(|v| v.as_str())
                    .unwrap_or("ui.status");
                let input = args.get("input").cloned().unwrap_or(json!({}));
                api.queue_operation(op, input).map_err(|e| e.to_string())
            }
            "read" => {
                let domain = args
                    .get("domain")
                    .and_then(|v| v.as_str())
                    .unwrap_or("app");
                let params = args.get("params").cloned().unwrap_or(json!({}));
                api.read(domain, params).map_err(|e| e.to_string())
            }
            "settings_set" => {
                let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("greeting");
                let val = args.get("value").cloned().unwrap_or(Value::Null);
                api.settings_set(key, val).map_err(|e| e.to_string())
            }
            "settings_get" => {
                let key = args.get("key").and_then(|v| v.as_str()).unwrap_or("greeting");
                api.settings_get(key).map_err(|e| e.to_string())
            }
            "log" => {
                let level = args.get("level").and_then(|v| v.as_str()).unwrap_or("info");
                let message = args.get("message").and_then(|v| v.as_str()).unwrap_or("fixture log");
                api.log(level, message, args.get("fields").cloned().unwrap_or(Value::Null));
                Ok(json!({"logged": true}))
            }
            "emit" => {
                let topic = args.get("topic").and_then(|v| v.as_str()).unwrap_or("fixture.topic");
                api.emit(topic, args.get("payload").cloned().unwrap_or(Value::Null))
                    .map_err(|e| e.to_string())
            }
            "stateful" => {
                let v = api.read("app", json!({})).map_err(|e| e.to_string())?;
                Ok(json!({"ok": true, "app": v}))
            }
            "open_screen" => {
                let screen = args.get("screen").and_then(|v| v.as_str()).unwrap_or("fixture_screen");
                api.host_call("ui.open_screen", json!({"screen": screen}))
                    .map_err(|e| e.to_string())
            }
            "open_modal" => {
                let modal = args.get("modal").and_then(|v| v.as_str()).unwrap_or("fixture_modal");
                api.host_call("ui.open_modal", json!({"modal": modal}))
                    .map_err(|e| e.to_string())
            }
            "status" => {
                let message = args.get("message").and_then(|v| v.as_str()).unwrap_or("fixture status");
                api.host_call("ui.status", json!({"message": message, "error": false}))
                    .map_err(|e| e.to_string())
            }
            _ => Ok(json!({"ok": true, "action": action, "args": args})),
        }
    }

    fn key_action(&mut self, _api: &mut Api, action: &str) -> PluginResult<HookOutcome> {
        match action {
            "ping" => Ok(HookOutcome::Handled {
                result: json!({"pong": true}),
            }),
            "panic" => panic!("fixture key action panic"),
            _ => Ok(HookOutcome::Pass),
        }
    }

    fn input(&mut self, _api: &mut Api, _event: InputEvent) -> PluginResult<InputDecision> {
        if env_on("FIXTURE_CAPTURE_ALL") {
            return Ok(InputDecision::Consume);
        }
        if let Ok(v) = std::env::var("FIXTURE_REPLACE_CHAR") {
            if let Some(ch) = v.chars().next() {
                return Ok(InputDecision::Replace {
                    event: InputEvent::Key {
                        code: "Char".into(),
                        char: Some(ch),
                        modifiers: vec![],
                        kind: "Press".into(),
                    },
                });
            }
        }
        Ok(InputDecision::Pass)
    }

    fn surface(&mut self, _api: &mut Api, request: SurfaceRequest) -> PluginResult<SurfaceResponse> {
        if let Some(path) = env_str("FIXTURE_SURFACE_LOG") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{}:{}", request.action, request.surface);
            }
        }
        let mut resp = SurfaceResponse::default();
        match request.action.as_str() {
            "render" => {
                let w = request.rect.width.max(1).min(20);
                let text = request.surface.clone();
                let short: String = text.chars().take(w as usize).collect();
                resp.ops.push(SurfaceOp::Text {
                    x: request.rect.x,
                    y: request.rect.y,
                    text: short,
                    style: Style {
                        fg: Color::Rgb(1, 2, 3),
                        bg: Color::Default,
                        modifiers: Modifiers::default(),
                    },
                });
                resp.hits.push(HitRegion {
                    id: format!("{}:hit", request.surface),
                    rect: request.rect,
                    cursor: true,
                    hover: true,
                    click: true,
                    drag: false,
                    scroll: false,
                });
            }
            "event" => {
                if let Some(InputEvent::Key { code, .. }) = &request.event {
                    if code == "Esc" {
                        resp.close = true;
                        resp.result = json!({"closed": "esc"});
                    }
                }
            }
            "open" => {
                resp.redraw = true;
            }
            "measure" => {
                if request.payload.get("slot").and_then(|v| v.as_str()) == Some("chat.after_messages")
                {
                    resp.slot_size = 1;
                }
            }
            _ => {}
        }
        Ok(resp)
    }

    fn worker(&mut self, api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "echo" => Ok(json!({"op": op, "payload": input, "worker": true})),
            "version" => Ok(json!({"id": Self::ID, "version": Self::VERSION})),
            "sleep" => {
                let ms = input.get("ms").and_then(|v| v.as_u64()).unwrap_or(50);
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(ms) {
                    if api.cancelled() {
                        return Err("cancelled".into());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(json!({"slept_ms": ms}))
            }
            "host_read" => {
                match api.read("app", json!({})) {
                    Ok(v) => Ok(json!({"read": v})),
                    Err(e) => Ok(json!({"error": {"code": e.code, "message": e.message}})),
                }
            }
            "cancel_check" => {
                let start = Instant::now();
                while start.elapsed() < Duration::from_millis(3000) {
                    if api.cancelled() {
                        return Ok(json!({"cancelled": true}));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(json!({"cancelled": false}))
            }
            "panic" => panic!("fixture worker panic requested"),
            "tool.start" => {
                let name = input.pointer("/call/name").and_then(|v| v.as_str()).unwrap_or("");
                match name {
                    "fixture_echo" => {
                        let args = input.pointer("/call/arguments").cloned().unwrap_or(json!({}));
                        Ok(json!({
                            "step": "done",
                            "content": format!("echo:{}", args.get("text").and_then(|v| v.as_str()).unwrap_or("")),
                            "is_error": false
                        }))
                    }
                    "fixture_ask" => {
                        self.ask_counter += 1;
                        let token = format!("ask-{}", self.ask_counter);
                        let q = input
                            .pointer("/args/question")
                            .and_then(|v| v.as_str())
                            .unwrap_or("What?");
                        Ok(json!({
                            "step": "input",
                            "token": token,
                            "request": {
                                "title": "Fixture asks",
                                "question": q,
                                "choices": ["yes", "no"],
                                "allow_custom": true
                            }
                        }))
                    }
                    other => Ok(json!({
                        "step": "done",
                        "content": format!("unknown tool {other}"),
                        "is_error": true
                    })),
                }
            }
            "tool.resume" => {
                let answer = input.pointer("/answer").cloned().unwrap_or(Value::Null);
                Ok(json!({
                    "step": "done",
                    "content": format!("asked:{}", answer),
                    "is_error": false
                }))
            }
            "tool.cancel" => Ok(json!({"cancelled": true})),
            "embedding.validate" => {
                let path = input.get("model_path").and_then(|v| v.as_str()).unwrap_or("");
                if path.contains("missing") {
                    return Err("fixture model not found".into());
                }
                Ok(json!({"dims": 4, "size": 1234, "model_identity": "fixture-model-v1"}))
            }
            "embedding.resolve" => Ok(json!({"model_identity": "fixture-model-v1"})),
            "embedding.embed" => {
                let texts = input.get("texts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let mut vectors = Vec::new();
                for t in texts {
                    let s = t.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    let n = s.bytes().map(|b| b as f32).sum::<f32>();
                    vectors.push(vec![1.0, 0.0, 0.0, (n % 97.0) / 100.0]);
                }
                Ok(json!({"vectors": vectors, "dims": 4, "model_identity": "fixture-model-v1"}))
            }
            "generation.probe" => {
                let settings = input.get("settings").cloned().unwrap_or(Value::Null);
                if settings.get("fail_probe").and_then(|v| v.as_bool()).unwrap_or(false) {
                    return Err("fixture probe failed".into());
                }
                Ok(json!({"ok": true, "message": "fixture backend ready"}))
            }
            "generation.list_models" => Ok(json!([
                {"id": "fixture-1", "label": "Fixture One", "context_length": 4096},
                {"id": "fixture-2", "label": "Fixture Two", "context_length": 8192}
            ])),
            "generation.stream_open" => {
                let id = format!("stream-{}", self.next_stream);
                self.next_stream += 1;
                let request = input.get("request").cloned().unwrap_or(Value::Null);
                let prompt = request
                    .pointer("/body/messages")
                    .and_then(|m| m.as_array())
                    .and_then(|a| a.last())
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_str())
                    .unwrap_or("hello")
                    .to_string();
                let events = vec![
                    GenEvent::Reasoning {
                        text: format!("thinking about {prompt}"),
                    },
                    GenEvent::Text {
                        text: format!("reply: {prompt}"),
                    },
                    GenEvent::Text {
                        text: " (done)".into(),
                    },
                    GenEvent::Finish {
                        reason: "stop".into(),
                    },
                ];
                self.streams.insert(id.clone(), events);
                Ok(json!({"token": id}))
            }
            "generation.stream_next" => {
                let token = input.get("token").and_then(|v| v.as_str()).unwrap_or("");
                let max = input.get("max_events").and_then(|v| v.as_u64()).unwrap_or(4) as usize;
                let Some(events) = self.streams.get_mut(token) else {
                    return Err("stream token not found".into());
                };
                let take = max.min(events.len());
                let batch: Vec<GenEvent> = events.drain(..take).collect();
                let finished = events.is_empty();
                if finished {
                    self.streams.remove(token);
                }
                Ok(json!({"events": batch, "finished": finished}))
            }
            "generation.stream_cancel" | "generation.stream_close" => {
                let token = input.get("token").and_then(|v| v.as_str()).unwrap_or("");
                self.streams.remove(token);
                Ok(json!({"ok": true}))
            }
            "generation.count_tokens" => {
                let text = input.get("text").and_then(|v| v.as_str()).unwrap_or("");
                Ok(json!({"tokens": text.split_whitespace().count().max(1)}))
            }
            "sync.prepare" => {
                let config = input.get("config").cloned().unwrap_or(json!({}));
                let key = config
                    .get("root")
                    .and_then(|v| v.as_str())
                    .unwrap_or("fixture-sync")
                    .replace(['/', '\\'], "_");
                Ok(json!({"workspace_key": key, "warnings": []}))
            }
            "sync.open" => {
                let token = format!(
                    "sync-{}-{}",
                    input.get("workspace_key").and_then(|v| v.as_str()).unwrap_or("default"),
                    self.next_stream
                );
                self.next_stream += 1;
                Ok(json!({
                    "session_token": token,
                    "capabilities": {"set_scope": true, "status": true, "pull": true, "push": true},
                    "interval_secs": 60,
                    "clean_api_keys": true
                }))
            }
            "sync.head" => Ok(json!({"revision": "rev-0", "entries": [], "unreadable": []})),
            "sync.fetch" => Ok(json!([])),
            "sync.commit" => Ok(json!({"outcome": "committed", "revision": "rev-1"})),
            "sync.set_scope" => Ok(json!({"ok": true})),
            "sync.status" => Ok(json!({"lines": ["fixture sync ok"], "details": {}})),
            "sync.close" => Ok(json!({"ok": true})),
            "sync.category.clean" => {
                let bytes: Vec<u8> = input
                    .get("bytes")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|b| b.as_u64().map(|n| n as u8)).collect())
                    .unwrap_or_default();
                let text = String::from_utf8_lossy(&bytes).replace("SECRET", "REDACTED");
                Ok(json!({"bytes": text.into_bytes()}))
            }
            "sync.category.merge" => {
                let to_text = |v: Option<&Value>| -> String {
                    match v {
                        Some(Value::Array(a)) => String::from_utf8_lossy(
                            &a.iter().filter_map(|b| b.as_u64().map(|n| n as u8)).collect::<Vec<u8>>(),
                        )
                        .into_owned(),
                        Some(Value::String(s)) => s.clone(),
                        _ => String::new(),
                    }
                };
                let local = to_text(input.get("local"));
                let remote = to_text(input.get("remote"));
                Ok(json!({"bytes": format!("{local}\n{remote}").into_bytes()}))
            }
            "service.call" => {
                let method = input.get("method").and_then(|v| v.as_str()).unwrap_or("");
                match method {
                    "echo" => Ok(json!({"echo": input.get("params").cloned().unwrap_or(Value::Null)})),
                    "fail" => Err("fixture service failed".into()),
                    "sleep" => {
                        let ms = input
                            .pointer("/params/ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(50);
                        std::thread::sleep(Duration::from_millis(ms));
                        Ok(json!({"slept": ms}))
                    }
                    _ => Err(format!("unknown fixture service method `{method}`")),
                }
            }
            "cli.invoke" => {
                if env_on("FIXTURE_CLI_PANIC") {
                    panic!("fixture CLI panic requested");
                }
                let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
                if command == "fixture-tui" {
                    return Ok(json!({
                        "exit_code": 0,
                        "stdout": "fixture-tui: opening screen\n",
                        "stderr": "",
                        "launch_tui": true,
                        "tui_surface": "fixture_screen"
                    }));
                }
                if let Some(ms) = env_str("FIXTURE_CLI_SLEEP_MS").and_then(|v| v.parse::<u64>().ok()) {
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_millis(ms) {
                        if api.cancelled() {
                            return Ok(json!({"exit_code": 1, "stdout": "", "stderr": "cancelled\n"}));
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                let sub = input.get("subcommand").and_then(|v| v.as_str()).unwrap_or("");
                let fail = input
                    .pointer("/flags/fail")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || sub == "fail";
                if sub == "sleep" {
                    std::thread::sleep(Duration::from_millis(
                        input.pointer("/flags/ms").and_then(|v| v.as_u64()).unwrap_or(50),
                    ));
                }
                let text = input
                    .pointer("/flags/text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("hello");
                let passthrough = input
                    .get("passthrough")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                if fail {
                    Ok(json!({"exit_code": 3, "stdout": "", "stderr": "fixture cli failure"}))
                } else {
                    Ok(json!({
                        "exit_code": 0,
                        "stdout": format!("{}:{}:{}", command, sub, text),
                        "stderr": format!("passthrough={}", passthrough.len())
                    }))
                }
            }
            "panic_worker" => panic!("fixture worker panic requested"),
            other => Err(format!("fixture worker does not implement `{other}`")),
        }
    }

    fn event(&mut self, _api: &mut Api, event: PluginEvent) -> PluginResult<()> {
        if let Some(path) = env_str("FIXTURE_EVENT_LOG") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{}", event.topic);
            }
        }
        Ok(())
    }

    fn tick(&mut self, _api: &mut Api, _now_ms: u64, _elapsed_ms: u64) -> PluginResult<()> {
        self.tick_count += 1;
        if let Some(path) = env_str("FIXTURE_TICK_LOG") {
            let _ = std::fs::write(path, self.tick_count.to_string());
        }
        Ok(())
    }

    fn settings_changed(&mut self, _api: &mut Api, _key: &str, _value: Value) -> PluginResult<()> {
        if let Some(path) = env_str("FIXTURE_SETTINGS_LOG") {
            let _ = std::fs::write(path, "changed");
        }
        Ok(())
    }

    fn deactivate(&mut self, _api: &mut Api) -> PluginResult<()> {
        if let Some(path) = env_str("FIXTURE_LIFECYCLE_LOG") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "deactivate");
            }
        }
        Ok(())
    }

    fn activate(&mut self, _api: &mut Api) -> PluginResult<()> {
        if let Some(path) = env_str("FIXTURE_LIFECYCLE_LOG") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "activate");
            }
        }
        Ok(())
    }

    fn shutdown(&mut self, _api: &mut Api) -> PluginResult<()> {
        if let Some(path) = env_str("FIXTURE_LIFECYCLE_LOG") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "shutdown");
            }
        }
        Ok(())
    }
}

export!(Fixture);
