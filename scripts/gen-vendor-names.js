// Generates crates/dv-core/src/vendor_names.rs from CrystalDiskInfo's Language/English.lang (MIT, (c) hiyohiyo).
// The .lang file is UTF-16; convert it first:
//   iconv -f UTF-16 -t UTF-8 English.lang | tr -d '\r' > english.lang
//   node scripts/gen-vendor-names.js english.lang crates/dv-core/src/vendor_names.rs
const fs = require('fs');
const [, , lang, out] = process.argv;
const text = fs.readFileSync(lang, 'utf8');
const sections = {};
let cur = null;
for (const raw of text.split('\n')) {
  const line = raw.trim();
  const m = line.match(/^\[(Smart[A-Za-z0-9]*)\]/);
  if (m) {
    cur = m[1];
    sections[cur] = [];
    continue;
  }
  if (line.startsWith('[')) {
    cur = null;
    continue;
  }
  if (!cur || line.startsWith(';')) continue;
  const kv = line.match(/^([0-9A-Fa-f]{2})=(.+)$/);
  if (!kv) continue;
  const id = parseInt(kv[1], 16);
  const name = kv[2].trim();
  // FF "Remaining Life" is a CrystalDiskInfo-internal pseudo attribute, not a drive attribute.
  if (!name || (id === 0xff && /Remaining Life/.test(name))) continue;
  const list = sections[cur];
  const i = list.findIndex((x) => x[0] === id);
  if (i >= 0) list[i] = [id, name];
  else list.push([id, name]);
}
const want = [
  'SmartSsd', 'SmartSamsung', 'SmartIntel', 'SmartIntelDc', 'SmartMicron', 'SmartSandForce',
  'SmartSanDisk', 'SmartKingston', 'SmartKingstonSA400', 'SmartKingstonKC600', 'SmartKingstonDC500', 'SmartKingstonSuv',
  'SmartPlextor', 'SmartOcz', 'SmartOczVector', 'SmartCorsair', 'SmartToshiba', 'SmartKioxia', 'SmartSKhynix', 'SmartWdc',
  'SmartSeagate', 'SmartSeagateIronWolf', 'SmartSeagateBarraCuda', 'SmartApacer', 'SmartYmtc', 'SmartScy',
  'SmartRecadata', 'SmartSiliconMotionCVC', 'SmartMtron',
];
const esc = (s) => s.split('\\').join('\\\\').split('"').join('\\"');
const hex = (i) => '0x' + i.toString(16).toUpperCase().padStart(2, '0');
let rs =
  '//! Vendor SSD attribute names, generated from CrystalDiskInfo `Language/English.lang` (MIT, (c) hiyohiyo) by\n' +
  '//! `scripts/gen-vendor-names.js`. Edit the generator, not this file.\n\n';
for (const w of want) {
  const list = (sections[w] || []).sort((a, b) => a[0] - b[0]);
  if (!list.length) console.error('empty section: ' + w);
  const ident = w.replace(/^Smart/, '').replace(/([a-z0-9])([A-Z])/g, '$1_$2').toUpperCase();
  rs += `pub(crate) static ${ident}: &[(u8, &str)] = &[\n`;
  rs += list.map(([i, n]) => `    (${hex(i)}, "${esc(n)}"),\n`).join('');
  rs += '];\n\n';
}
fs.writeFileSync(out, rs.trimEnd() + '\n');
console.log('wrote', want.length, 'families');
