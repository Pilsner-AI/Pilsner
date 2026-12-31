use super::*;
use pilsner_domain::worker::WorkerLimits;
use serde_json::json;

fn fixture(kind: WorkerKind, variable: &str, args: &[&str]) -> (WorkerProgram, WorkerRequest) {
    let command = std::env::var(variable).expect("supply the pinned absolute tool path");
    let program = WorkerProgram::new(kind, &command).unwrap();
    let request = WorkerRequest {
        id: format!("real-tool-{variable}"),
        workspace_id: "real-tool-fixture".into(),
        kind,
        command,
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        environment_keys: vec![],
        limits: WorkerLimits {
            wall_clock_ms: 10_000,
            output_bytes: 128 * 1024,
            ..WorkerLimits::default()
        },
    };
    (program, request)
}

#[tokio::test]
#[ignore = "requires the pinned Bun binary and functional Linux worker sandbox"]
async fn bun() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("source.txt"), "pilsner-worker\n").unwrap();
    std::fs::write(
        workspace.path().join("main.ts"),
        r#"const value: string = await Bun.file("/workspace/source.txt").text();
if (value.trim() !== "pilsner-worker") throw new Error("workspace read failed");
let refused = false;
try { await Bun.write("/workspace/unexpected.txt", "denied"); } catch { refused = true; }
if (!refused) throw new Error("workspace is writable");
console.log(JSON.stringify({bun: Bun.version, value: value.trim()}));"#,
    )
    .unwrap();
    let (program, request) = fixture(WorkerKind::Bun, "PILSNER_TEST_BUN", &["/workspace/main.ts"]);
    let result = run_worker(&program, request, workspace.path())
        .await
        .unwrap();
    assert_eq!(result.status, "completed", "{}", result.stderr);
    assert!(!workspace.path().join("unexpected.txt").exists());
    assert_eq!(
        serde_json::from_str::<Value>(&result.stdout).unwrap(),
        json!({"bun": "1.3.14", "value": "pilsner-worker"})
    );
}

#[tokio::test]
#[ignore = "requires the pinned clangd binary and functional Linux worker sandbox"]
async fn clangd() {
    let workspace = tempfile::tempdir().unwrap();
    const URI: &str = "file:///workspace/example.c";
    const SOURCE: &str = "int demo_answer = 42;\nint main(void) { return demo_answer; }\n";
    std::fs::write(workspace.path().join("example.c"), SOURCE).unwrap();
    std::fs::write(workspace.path().join("compile_flags.txt"), "-std=c11\n").unwrap();
    let (program, request) = fixture(
        WorkerKind::LanguageServer,
        "PILSNER_TEST_CLANGD",
        &[
            "--background-index=0",
            "--clang-tidy=0",
            "--enable-config=0",
            "-j=1",
        ],
    );
    let (mut lsp, initial) = LspSession::start(&program, request, workspace.path())
        .await
        .unwrap();
    assert_eq!(initial["capabilities"]["hoverProvider"], true);
    lsp.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {"uri": URI, "languageId": "c", "version": 1, "text": SOURCE}
        }),
    )
    .unwrap();
    let query = json!({"textDocument": {"uri": URI}, "position": {"line": 1, "character": 26}});
    let hover = lsp
        .request("textDocument/hover", query.clone())
        .await
        .unwrap();
    assert!(
        hover["result"]["contents"]["value"]
            .as_str()
            .is_some_and(|s| s.contains("demo_answer")),
        "{hover}"
    );
    let definition = lsp.request("textDocument/definition", query).await.unwrap();
    assert_eq!(definition["result"][0]["uri"], URI, "{definition}");
    assert_eq!(definition["result"][0]["range"]["start"]["line"], 0);
    let result = lsp.shutdown().await.unwrap();
    assert_eq!(result.status, "completed", "{}", result.stderr);
}

#[tokio::test]
#[ignore = "requires the pinned NetCoreDbg binary and functional Linux worker sandbox"]
async fn netcoredbg() {
    let workspace = tempfile::tempdir().unwrap();
    let (program, request) = fixture(
        WorkerKind::Debugger,
        "PILSNER_TEST_NETCOREDBG",
        &["--interpreter=vscode"],
    );
    let shim = Path::new(&request.command).with_file_name("libdbgshim.so");
    let program = program
        .with_runtime_mount(shim, "/runtime/libdbgshim.so")
        .unwrap();
    let (mut dap, capabilities) = DapSession::start(&program, request, workspace.path(), "coreclr")
        .await
        .unwrap();
    assert_eq!(
        capabilities["supportsConfigurationDoneRequest"], true,
        "{capabilities}"
    );
    let capabilities = dap.next_event().await.unwrap();
    assert_eq!(capabilities["event"], "capabilities");
    assert_eq!(
        capabilities["body"]["capabilities"]["supportsCancelRequest"],
        true
    );
    assert_eq!(dap.next_event().await.unwrap()["event"], "initialized");
    let result = dap.disconnect().await.unwrap();
    assert_eq!(result.status, "completed", "{}", result.stderr);
}

#[tokio::test]
#[ignore = "requires the compiled native debug worker and static fixture in a functional Linux worker sandbox"]
async fn native_debug() {
    let workspace = tempfile::tempdir().unwrap();
    let (_, mut request) = fixture(
        WorkerKind::Debugger,
        "PILSNER_TEST_NATIVE_DEBUG_WORKER",
        &[],
    );
    let debuggee =
        std::env::var_os("PILSNER_TEST_NATIVE_DEBUGGEE").expect("supply the static fixture");
    let program = NativeDebugProgram::new(&request.command, debuggee).unwrap();
    assert!(matches!(
        run_native_debug(&program, request.clone(), workspace.path()).await,
        Err(WorkerError::Invalid(_))
    ));
    request.limits.process_count = 2;
    let result = run_native_debug(&program, request.clone(), workspace.path())
        .await
        .unwrap();
    assert_eq!(
        result.worker.status, "completed",
        "{}",
        result.worker.stderr
    );
    assert_eq!(result.entry.thread_id, result.stepped.thread_id);
    assert_eq!(
        result.stepped.instruction_pointer,
        result.entry.instruction_pointer + 1
    );
    let entry: std::collections::HashMap<_, _> = result.entry.registers.unwrap().iter().collect();
    let stepped: std::collections::HashMap<_, _> =
        result.stepped.registers.unwrap().iter().collect();
    assert_eq!(entry.len(), 17);
    assert_eq!(entry["rip"], result.entry.instruction_pointer);
    assert_eq!(stepped["rip"], entry["rip"] + 1);
    assert_ne!(entry["rsp"], 0);
    assert_eq!(stepped["rsp"], entry["rsp"]);
    assert_eq!(result.outcome, DebugOutcome::Exited(42), "{result:?}");
    assert_eq!(result.output, "native debuggee ran\n");
    assert!(!workspace.path().join("unexpected").exists());

    let replacing = tempfile::tempdir().unwrap();
    std::fs::write(replacing.path().join("replace"), []).unwrap();
    let result = run_native_debug(&program, request.clone(), replacing.path())
        .await
        .unwrap();
    assert_eq!(result.outcome, DebugOutcome::ReplacedExecutable);
    assert!(result.output.is_empty());

    let hanging = tempfile::tempdir().unwrap();
    std::fs::write(hanging.path().join("hang"), []).unwrap();
    request.limits.wall_clock_ms = 1_000;
    assert!(matches!(
        run_native_debug(&program, request, hanging.path()).await,
        Err(WorkerError::TimedOut)
    ));
}

#[tokio::test]
#[ignore = "requires the compiled native debug worker and a static Rust fixture in a functional Linux worker sandbox"]
async fn native_debug_source_locations() {
    let workspace = tempfile::tempdir().unwrap();
    let (_, mut request) = fixture(
        WorkerKind::Debugger,
        "PILSNER_TEST_NATIVE_DEBUG_WORKER",
        &[],
    );
    request.limits.process_count = 2;
    let debuggee = std::env::var_os("PILSNER_TEST_NATIVE_DEBUG_SOURCE_FIXTURE")
        .expect("supply native_debug_source_fixture compiled with debug info");
    let program = NativeDebugProgram::new(&request.command, &debuggee).unwrap();
    let single = run_native_debug(&program, request.clone(), workspace.path())
        .await
        .unwrap();
    assert_eq!(
        single.entry.instruction_pointer + 1,
        single.stepped.instruction_pointer
    );
    assert_eq!(single.entry.source, single.stepped.source);
    let denied =
        run_native_debug_with_source_step(&program, request.clone(), workspace.path(), |_| async {
            false
        })
        .await
        .unwrap();
    assert!(!denied.source_step);
    assert_eq!(
        denied.stepped.instruction_pointer,
        single.stepped.instruction_pointer
    );
    let result = run_native_debug_with_source_step(
        &program,
        request.clone(),
        workspace.path(),
        |source| async move {
            source.path.ends_with("native_debug_source_fixture.rs") && source.line == 12
        },
    )
    .await
    .unwrap();
    assert!(result.source_step);
    assert_eq!(
        result.stepped.instruction_pointer,
        single.entry.instruction_pointer + 9
    );
    for (stop, line) in [(result.entry, 12), (result.stepped, 15)] {
        let source = stop.source.expect("expected Rust source location");
        assert!(
            source.path.ends_with("native_debug_source_fixture.rs"),
            "{source:?}"
        );
        assert_eq!(source.line, line);
        assert!(stop.registers.is_some());
    }
    assert_eq!(result.outcome, DebugOutcome::Exited(42));

    let target = |line| {
        DebugBreakpoint::new(
            workspace.path(),
            "crates/runtime/src/worker/native_debug_source_fixture.rs",
            line,
        )
        .unwrap()
    };
    for (line, offset) in [(12, 0), (15, 9)] {
        let hit = run_native_debug_to_breakpoint(
            &program,
            request.clone(),
            workspace.path(),
            target(line),
        )
        .await
        .unwrap();
        assert_eq!(hit.breakpoint, Some(DebugBreakpointOutcome::Hit));
        assert_eq!(
            hit.stepped.instruction_pointer,
            hit.entry.instruction_pointer + offset
        );
        assert_eq!(hit.stepped.source.unwrap().line, line);
        assert_eq!(hit.outcome, DebugOutcome::Exited(42));
    }
    let missed =
        run_native_debug_to_breakpoint(&program, request.clone(), workspace.path(), target(1))
            .await
            .unwrap();
    assert_eq!(missed.breakpoint, Some(DebugBreakpointOutcome::Exited));
    assert_eq!(missed.outcome, DebugOutcome::Exited(42));

    // Replace the fixture's padding with a finite loop on the entry line.
    // Give it more iterations than the stepping cap, but let continue exit.
    use object::{Object, ObjectSegment, read::elf::ElfFile64};
    let mut image = std::fs::read(debuggee).unwrap();
    let elf = ElfFile64::<object::LittleEndian>::parse(image.as_slice()).unwrap();
    let offset = elf
        .segments()
        .find_map(|segment| {
            let (offset, size) = segment.file_range();
            let within = elf.entry().checked_sub(segment.address())?;
            (within < size).then_some((offset + within) as usize)
        })
        .unwrap();
    assert_eq!(image[offset + 1..offset + 9], [0x90; 8]);
    // mov ecx, 130; loop .; nop
    image[offset + 1..offset + 9].copy_from_slice(&[0xb9, 130, 0, 0, 0, 0xe2, 0xfe, 0x90]);
    let capped = workspace.path().join("capped.elf");
    std::fs::write(&capped, &image).unwrap();
    let program = NativeDebugProgram::new(&request.command, &capped).unwrap();
    let result =
        run_native_debug_with_source_step(&program, request.clone(), workspace.path(), |_| async {
            true
        })
        .await
        .unwrap();
    assert!(result.source_step);
    assert_eq!(result.entry.source, result.stepped.source);
    assert_eq!(
        result.stepped.instruction_pointer,
        result.entry.instruction_pointer + 6
    );
    assert_eq!(
        result
            .stepped
            .registers
            .unwrap()
            .iter()
            .find(|(name, _)| *name == "rcx"),
        Some(("rcx", 4))
    );
    assert_eq!(result.outcome, DebugOutcome::Exited(42));
    let missed =
        run_native_debug_to_breakpoint(&program, request.clone(), workspace.path(), target(15))
            .await
            .unwrap();
    assert_eq!(missed.breakpoint, Some(DebugBreakpointOutcome::Limit));
    assert_eq!(
        missed.stepped.instruction_pointer,
        missed.entry.instruction_pointer + 6
    );
    assert_eq!(
        missed
            .stepped
            .registers
            .unwrap()
            .iter()
            .find(|&(name, _)| name == "rcx"),
        Some(("rcx", 4))
    );

    // A tracee's own SIGTRAP must end the line operation, even on the same line.
    image[offset + 1] = 0xcc; // int3
    std::fs::write(&capped, image).unwrap();
    let interrupted =
        run_native_debug_to_breakpoint(&program, request.clone(), workspace.path(), target(15))
            .await
            .unwrap();
    assert_eq!(
        interrupted.breakpoint,
        Some(DebugBreakpointOutcome::Interrupted)
    );
    assert_eq!(interrupted.outcome, DebugOutcome::Signaled(libc::SIGTRAP));
    let result =
        run_native_debug_with_source_step(&program, request, workspace.path(), |_| async { true })
            .await;
    assert!(
        matches!(&result, Err(WorkerError::NativeDebugExited(message))
            if message.contains("debuggee did not stop after one instruction")),
        "{result:?}"
    );
}
