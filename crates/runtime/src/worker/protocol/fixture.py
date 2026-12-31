# Deterministic stdio peer. No host providers or debuggee processes.
import json
import sys
import time


def receive():
    header = sys.stdin.buffer.readline()
    assert header.startswith(b"Content-Length: "), header
    assert sys.stdin.buffer.readline() == b"\r\n"
    return json.loads(sys.stdin.buffer.read(int(header.split(b": ")[1])))


def send(message):
    body = json.dumps(message, ensure_ascii=False).encode()
    header = f"Content-Length: {len(body)}\r\n\r\n".encode()
    sys.stdout.buffer.write(header + body)
    sys.stdout.buffer.flush()


def rpc(**message):
    send(dict(jsonrpc="2.0", **message))


def dap_response(request, sequence, **body):
    send(dict(type="response", request_seq=request["seq"], seq=sequence,
              command=request["command"], success=True, body=body))


def lsp():
    initial = receive()
    assert initial["method"] == "initialize"
    assert initial["params"]["rootUri"] == "file:///workspace"
    rpc(id=initial["id"], result={"capabilities": {"hoverProvider": True}})
    assert receive()["method"] == "initialized"
    document = receive()
    assert document["method"] == "textDocument/didOpen"
    assert document["params"]["textDocument"]["uri"] == "file:///workspace/demo.txt"
    assert document["params"]["textDocument"]["text"] == "caf\u00e9"
    hover = receive()
    assert hover["method"] == "textDocument/hover"
    rpc(method="textDocument/publishDiagnostics", params={"diagnostics": []})
    rpc(id="edit", method="workspace/applyEdit", params={})
    denied = receive()
    assert denied["id"] == "edit" and denied["error"]["code"] == -32601
    rpc(id=hover["id"], result={"contents": "fixture caf\u00e9"})
    definition = receive()
    assert definition["method"] == "textDocument/definition"
    rpc(id=definition["id"], error={"code": -32601, "message": "fixture error"})
    shutdown = receive()
    assert shutdown["method"] == "shutdown"
    rpc(id=shutdown["id"], result=None)
    assert receive()["method"] == "exit"


def dap():
    initial = receive()
    assert initial["command"] == "initialize"
    assert initial["arguments"]["adapterID"] == "fixture"
    assert not initial["arguments"]["supportsRunInTerminalRequest"]
    dap_response(initial, 1, supportsConfigurationDoneRequest=True)
    threads = receive()
    assert threads["command"] == "threads"
    send(dict(seq=2, type="event", event="stopped", body={"threadId": 42}))
    send(dict(seq=3, type="request", command="runInTerminal", arguments={}))
    denied = receive()
    assert denied["request_seq"] == 3 and not denied["success"]
    dap_response(threads, 4, threads=[{"id": 42, "name": "fixture"}])
    stack = receive()
    assert stack["command"] == "stackTrace"
    assert stack["seq"] > denied["seq"]
    dap_response(stack, 5, stackFrames=[])
    disconnect = receive()
    assert disconnect["command"] == "disconnect"
    dap_response(disconnect, 6)


mode = sys.argv[1]
if mode == "lsp":
    lsp()
elif mode == "dap":
    dap()
elif mode == "mismatch":
    request = receive()
    rpc(id=request["id"] + 1, result={"capabilities": {}})
elif mode == "oversize":
    receive()
    sys.stdout.buffer.write(b"Content-Length: 999999999\r\n\r\n")
    sys.stdout.buffer.flush()
    time.sleep(10)
elif mode == "stderr":
    receive()
    sys.stderr.buffer.write(b"x" * 1024)
    sys.stderr.buffer.flush()
    time.sleep(10)
elif mode == "idle":
    request = receive()
    rpc(id=request["id"], result={"capabilities": {}})
    assert receive()["method"] == "initialized"
    time.sleep(10)
elif mode == "flood":
    request = receive()
    rpc(id=request["id"], result={"capabilities": {}})
    assert receive()["method"] == "initialized"
    for _ in range(300):
        rpc(method="window/logMessage")
else:
    raise ValueError(mode)
