import type { RecordState } from './metrics.ts';

export const receiptDelayMs = 120;

/** Each isolated browser task owns one private server row. Only the POST
 * response reveals the receipt. A different document reads committed data. */
export function startReceiptFixture() {
  const rows = new Map<string, RecordState>();
  const html = (body: string) => new Response('<!doctype html><meta charset="utf-8">' + body, {
    headers: { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' },
  });
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    async fetch(req) {
      const url = new URL(req.url);
      const [, path, id] = url.pathname.split('/');
      const row = id && rows.get(id);
      if (!row) return new Response(null, { status: 404 });
      if (path === 'edit' && req.method === 'GET') {
        return html(`<title>Editor</title><p>Unsaved</p>
          <input aria-label="Draft" value="old"><button>Save</button><output role="status">Pending</output>
          <script>
            document.querySelector("button").onclick = async () => {
              const result = await fetch("/write/${id}", {method:"POST", body:document.querySelector("input").value});
              document.querySelector("output").textContent = await result.text();
            }
          </script>`);
      }
      if (path === 'write' && req.method === 'POST' && req.headers.get('origin') === url.origin) {
        row.posts++;
        if (row.posts !== 1 || await req.text() !== row.expected) {
          return new Response('Rejected', { status: 409 });
        }
        await Bun.sleep(receiptDelayMs);
        row.saved = row.expected;
        return new Response(row.receipt, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
      }
      if (path === 'read' && req.method === 'GET') {
        row.reads++;
        return html(`<title>Readback</title><p>Saved value ${row.saved || 'UNSAVED'}</p>`);
      }
      return new Response(null, { status: 405 });
    },
  });
  const base = `http://127.0.0.1:${server.port}`;
  return {
    next() {
      const id = crypto.randomUUID();
      const record: RecordState = {
        expected: '上海-' + crypto.randomUUID(), receipt: '已确认-' + crypto.randomUUID(),
        posts: 0, reads: 0, saved: '',
      };
      rows.set(id, record);
      return { edit: `${base}/edit/${id}`, read: `${base}/read/${id}`, record };
    },
    stop() { server.stop(true); },
  };
}
