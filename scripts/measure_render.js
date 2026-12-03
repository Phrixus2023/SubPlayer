// CDP 连上 Electron 页面，量化翻译期间前端的真实开销。
// 用法：node scripts/measure_render.js <ws-url> [click]
//   ws-url  页面的 webSocketDebuggerUrl（curl http://127.0.0.1:9223/json/list 获取）
//   click   加上这个参数会点击「提交翻译」，用于配合外部 CPU 采样
const wsUrl = process.argv[2];
const doClick = process.argv.includes("click");
if (!wsUrl) { console.error("need ws url"); process.exit(1); }

const ws = new WebSocket(wsUrl);
let msgId = 0;
const pending = new Map();
ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id); }
};
ws.onopen = async () => {
  try {
    const evalJs = async (expr) => {
      const r = await call("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || "page error");
      return r.result.value;
    };
    const call = (method, params) => new Promise((resolve, reject) => {
      const id = ++msgId;
      pending.set(id, (m) => m.error ? reject(new Error(method + ": " + JSON.stringify(m.error))) : resolve(m.result));
      ws.send(JSON.stringify({ id, method, params }));
    });

    const state = await evalJs("JSON.stringify({jobId: S.jobId, segs: S.segments.length, status: S.job && S.job.status})");
    console.log("page state:", state);
    const render = await evalJs(`(() => {
      const out = [];
      for (let i = 0; i < 5; i++) {
        const t0 = performance.now();
        renderTable();
        out.push(performance.now() - t0);
      }
      return {segments: S.segments.length, renderMs: out.map(x => Math.round(x * 10) / 10)};
    })()`);
    console.log("renderTable x5 (ms):", JSON.stringify(render.renderMs), "rows:", render.segments);
    const pollCost = await evalJs(`(async () => {
      const t0 = performance.now();
      const r = await fetch('/api/jobs/' + S.jobId).then(x => x.json());
      const t1 = performance.now();
      return { jsonKB: Math.round(JSON.stringify(r).length / 1024), fetchParseMs: Math.round((t1 - t0) * 10) / 10 };
    })()`);
    console.log("poll payload:", JSON.stringify(pollCost));
    if (doClick) {
      await evalJs("$('#translateBtn').click(); 'clicked'");
      console.log("translate clicked");
    }
    ws.close();
    process.exit(0);
  } catch (e) {
    console.error("FAIL:", e.message);
    process.exit(1);
  }
};
