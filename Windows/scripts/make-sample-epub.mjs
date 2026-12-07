// Writes a small, original EPUB 3 for smoke tests: node make-sample-epub.mjs <out.epub>
// Entries are stored (not compressed), with `mimetype` first, as the format requires.
import { writeFileSync } from "node:fs";
import { crc32 } from "node:zlib";

const paragraph = (n) =>
  `<p>Morning ${n}. The kettle ticked as it cooled, and the window held a pale square of light on the table. ` +
  `She turned the page slowly, the way one opens a door into a quiet room, and read until the light had moved ` +
  `a hand's width across the wood. Nothing in the house asked anything of her.</p>`;
const chapter = (title, start) => `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en"><head><title>${title}</title></head>
<body><h1>${title}</h1>${Array.from({ length: 24 }, (_, i) => paragraph(start + i)).join("\n")}</body></html>`;

const files = [
  ["mimetype", "application/epub+zip"],
  ["META-INF/container.xml", `<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>`],
  ["EPUB/package.opf", `<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="id">urn:uuid:7e57ab1e-5a3b-4c1e-9b0a-000000000001</dc:identifier>
<dc:title>Quiet Hours</dc:title><dc:creator>Stillleaf Sample</dc:creator><dc:language>en</dc:language>
<meta property="dcterms:modified">2026-12-06T00:00:00Z</meta></metadata>
<manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="c1" href="one.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="two.xhtml" media-type="application/xhtml+xml"/></manifest>
<spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>`],
  ["EPUB/nav.xhtml", `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Contents</title></head>
<body><nav epub:type="toc"><ol><li><a href="one.xhtml">One</a></li><li><a href="two.xhtml">Two</a></li></ol></nav></body></html>`],
  ["EPUB/one.xhtml", chapter("One", 1)],
  ["EPUB/two.xhtml", chapter("Two", 25)],
];

const locals = [], centrals = [];
let offset = 0;
for (const [name, text] of files) {
  const nameBytes = Buffer.from(name), data = Buffer.from(text), crc = crc32(data) >>> 0;
  const local = Buffer.alloc(30);
  local.writeUInt32LE(0x04034b50, 0); local.writeUInt16LE(20, 4); local.writeUInt32LE(crc, 14);
  local.writeUInt32LE(data.length, 18); local.writeUInt32LE(data.length, 22); local.writeUInt16LE(nameBytes.length, 26);
  const central = Buffer.alloc(46);
  central.writeUInt32LE(0x02014b50, 0); central.writeUInt16LE(20, 4); central.writeUInt16LE(20, 6);
  central.writeUInt32LE(crc, 16); central.writeUInt32LE(data.length, 20); central.writeUInt32LE(data.length, 24);
  central.writeUInt16LE(nameBytes.length, 28); central.writeUInt32LE(offset, 42);
  locals.push(local, nameBytes, data); centrals.push(central, nameBytes);
  offset += local.length + nameBytes.length + data.length;
}
const directory = Buffer.concat(centrals), end = Buffer.alloc(22);
end.writeUInt32LE(0x06054b50, 0); end.writeUInt16LE(files.length, 8); end.writeUInt16LE(files.length, 10);
end.writeUInt32LE(directory.length, 12); end.writeUInt32LE(offset, 16);
writeFileSync(process.argv[2], Buffer.concat([...locals, directory, end]));
