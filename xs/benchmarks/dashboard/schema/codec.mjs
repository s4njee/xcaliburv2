// Canonical rows stay explicit at the API boundary. Compress repeated metadata for
// relay storage so a reason per missing measurement does not inflate stored runs.
export async function pack(value) {
  const bytes = new TextEncoder().encode(JSON.stringify(value));
  const stream = new Blob([bytes]).stream().pipeThrough(new CompressionStream('gzip'));
  const compressed = new Uint8Array(await new Response(stream).arrayBuffer());
  let binary = '';
  for (let i = 0; i < compressed.length; i += 8192) binary += String.fromCharCode(...compressed.subarray(i, i + 8192));
  const data = btoa(binary);
  if (compressed.length > 120 * 1024) throw new Error('compressed schema document exceeds the relay storage limit; split this dataset');
  return { schemaVersion: 1, encoding: 'gzip-base64', data };
}
// Base64 belongs to the JSON transport. Store the compressed bytes themselves so
// its 4/3 expansion does not consume the Durable Object's per-value allowance.
export function storageDocument(value) {
  if (value?.schemaVersion !== 1 || value.encoding !== 'gzip-base64' || typeof value.data !== 'string') throw new Error('unsupported transport encoding');
  return { schemaVersion: 1, encoding: 'gzip-bytes', data: Uint8Array.from(atob(value.data), (c) => c.charCodeAt(0)) };
}
export async function unpack(value) {
  if (value?.schemaVersion !== 1) throw new Error('unsupported stored schema encoding');
  let bytes;
  if (value.encoding === 'gzip-base64' && typeof value.data === 'string') bytes = Uint8Array.from(atob(value.data), (c) => c.charCodeAt(0));
  else if (value.encoding === 'gzip-bytes' && value.data instanceof Uint8Array) bytes = value.data;
  else throw new Error('unsupported stored schema encoding');
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('gzip'));
  return JSON.parse(await new Response(stream).text());
}
