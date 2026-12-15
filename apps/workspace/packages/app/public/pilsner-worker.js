// One WebAssembly instance per browser worker. Only this worker sees its memory.
const engine = WebAssembly.instantiateStreaming(fetch("/pilsner-engine.wasm"), {})
  .then(({instance}) => instance.exports);
const utf8 = new TextEncoder();
const decoder = new TextDecoder();
self.onmessage = async ({data: {id, rows}}) => {
  try {
    const api = await engine;
    const bytes = utf8.encode(JSON.stringify(rows));
    const input = api.reserve_input(bytes.length);
    if (!input) throw new RangeError("Page exceeds the working set");
    new Uint8Array(api.memory.buffer, input, bytes.length).set(bytes);
    const size = api.process_page();
    if (!size) throw new Error("Invalid timeline");
    const result = new Uint8Array(api.memory.buffer, api.result_bytes(), size);
    self.postMessage({id, rows:JSON.parse(decoder.decode(result))});
  } catch {
    self.postMessage({id,failed:true});
  }
};
