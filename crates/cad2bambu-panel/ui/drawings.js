'use strict';
function spool(x, y, r, full) {
  const wound = full ? 0.84 : 0.62;
  let svg = `<g transform="translate(${x} ${y})"><circle r="${r}" fill="var(--bob)" stroke="var(--trazo)" stroke-width="1.5"/>`
    + `<circle r="${r * wound}" fill="${full ? 'var(--ember)' : 'var(--trazo)'}"/>`;
  for (let k = wound - 0.07; k > 0.45; k -= 0.08)
    svg += `<circle r="${r * k}" fill="none" stroke="${full ? 'var(--ember2)' : 'var(--bob)'}" stroke-width="1.6"/>`;
  svg += `<circle r="${r * 0.4}" fill="var(--bob)"/>`;
  for (const turn of [0, 120, 240])
    svg += `<path d="M0 ${-r * 0.17}V${-r * 0.4}" stroke="var(--trazo)" stroke-width="4" transform="rotate(${turn})"/>`;
  return svg + `<circle r="${r * 0.17}" fill="var(--sup)" stroke="var(--trazo)" stroke-width="1.5"/></g>`;
}

function printer(states) {
  let svg = '';
  states.forEach((state, i) => {
    const y = 156 + i * 130, port = 812 + i * 22;
    const path = `M462 ${y - 41}C${600 + i * 20} ${y - 58 - i * 14} ${port} ${-40 + i * 70} ${port} 176`;
    if (state === 'connected') svg += `<path class="fil" d="${path}"/>`;
    else if (state === 'broken') svg += `<path class="fil" pathLength="100" stroke-dasharray="36 17 47 9" d="${path}"/>`;
    else svg += `<path class="fil" style="stroke:var(--trazo)" d="M462 ${y - 30}c46 -8 74 6 84 30s-10 40 -26 34s-10 -26 8 -28"/>`;
    svg += spool(462, y, 48, state !== 'not_connected');
  });
  svg += '<g stroke="var(--trazo)" stroke-width="1.5" fill="var(--bob)"><rect x="790" y="176" width="88" height="62" rx="4"/>'
    + '<path d="M790 190h88M790 203h88M790 216h88"/><path d="M812 238h44v18l-14 20h-16l-14 -20z"/></g>';
  if (states.includes('connected')) {
    for (let k = 0; k < 8; k++)
      svg += `<rect x="714" y="${476 - k * 18.4}" width="${k === 7 ? 126 : 240}" height="17.6" rx="8.8" fill="var(--ember${k % 2 ? '2' : ''})"/>`;
    svg += '<path d="M834 276v72" stroke="var(--ember)" stroke-width="6" stroke-linecap="round"/>';
  }
  return `<svg class="fondo" aria-hidden="true">${svg}<path d="M650 497h368" stroke="var(--trazo)" stroke-width="7" stroke-linecap="round"/></svg>`;
}

function plate() {
  let grid = '';
  for (let k = 1; k < 8; k++) grid += `M${108 + k * 53} 116L${48 + k * 68} 440`;
  for (const y of [142, 174, 212, 256, 308, 370])
    grid += `M${108 - 60 * (y - 116) / 324} ${y}H${532 + 60 * (y - 116) / 324}`;
  return '<svg class="fondo" aria-hidden="true"><path d="M108 116H532L592 440H48z" fill="var(--placa)"/>'
    + `<path d="${grid}" stroke="var(--placa2)" fill="none"/><path d="M48 440H592v9H48z" fill="var(--placa2)"/></svg>`;
}

const smallPlate = '<svg width="320" height="130" aria-hidden="true"><path d="M36 48H284L320 118H0z" fill="var(--placa)"/>'
  + '<path d="M0 118H320v6H0z" fill="var(--placa2)"/></svg>';

// Cada estado es true (está), false (falta) o null (todavía se comprueba).
function layers(states) {
  const drawn = states.map((ready, i) => {
    const y = 196 + i * 96, x = 268, base = i === 3;
    const top = `M${x - 190} ${y}L${x} ${y - 62}L${x + 190} ${y}L${x} ${y + 62}z`;
    const side = `M${x - 190} ${y}L${x} ${y + 62}L${x + 190} ${y}v26L${x} ${y + 88}L${x - 190} ${y + 26}z`;
    const lead = `<path class="cota" d="M${x + 194} ${y + 13}H572"/><circle cx="572" cy="${y + 13}" r="3.5" fill="var(--sec)"/>`;
    if (!ready)
      return lead + `<path d="${top}${side}" fill="var(--sup)" fill-opacity=".55" stroke="var(--${ready === null ? 'trazo' : 'mal'})" stroke-width="2.2" stroke-dasharray="8 7"/>`;
    const lines = [8, 17].map(k => `<path d="M${x - 190} ${y + k}L${x} ${y + 62 + k}L${x + 190} ${y + k}" fill="none" stroke="#0003"/>`).join('');
    return lead + `<path d="${side}" fill="var(--${base ? 'placa2' : 'ember2'})"/>${lines}`
      + `<path d="${top}" fill="var(--${base ? 'placa' : 'ember'})" stroke="var(--sup)" stroke-width="1.5"/>`;
  });
  return `<svg class="fondo" aria-hidden="true">${drawn.reverse().join('')}</svg>`;
}

function amsUnits(count) {
  const units = Math.ceil(count / 4), big = units < 3;
  let svg = '';
  for (let u = 0; u < units; u++) {
    const x = big ? 48 : 48 + (u % 2) * 232, y = big ? 122 + u * 172 : 122 + Math.floor(u / 2) * 112;
    svg += `<g transform="translate(${x} ${y}) scale(${big ? 1 : 0.5})"><path d="M0 126V52Q0 0 52 0H388Q440 0 440 52V126Q440 144 422 144H18Q0 144 0 126z" fill="var(--placa)"/>`
      + '<path d="M0 112H440v14Q440 144 422 144H18Q0 144 0 126z" fill="var(--placa2)"/>';
    for (let k = 0; k < 4; k++) {
      const n = u * 4 + k + 1, cx = 64 + k * 104;
      svg += n <= count ? spool(cx, 60, 44, true)
        : `<circle cx="${cx}" cy="60" r="42" fill="none" stroke="var(--trazo)" stroke-width="2" stroke-dasharray="7 7"/>`;
      svg += `<text x="${cx}" y="134" class="num">${n}</text>`;
    }
    svg += '</g>';
  }
  return `<svg class="fondo" aria-hidden="true">${svg}</svg>`;
}

const colorDot = color => `<svg width="22" height="22" aria-hidden="true"><circle cx="11" cy="11" r="7" fill="none" stroke="${color}" stroke-width="7"/><circle cx="11" cy="11" r="10.4" fill="none" stroke="var(--trazo)"/></svg>`;

// Las vistas traen un fondo liso: se borra desde los bordes para apoyar la pieza en la placa.
async function cutOut(url) {
  const image = new Image();
  image.src = url;
  await image.decode();
  const scale = Math.min(1, 900 / image.width);
  const w = Math.round(image.width * scale), h = Math.round(image.height * scale);
  const canvas = document.createElement('canvas');
  canvas.width = w; canvas.height = h;
  const pen = canvas.getContext('2d', { willReadFrequently: true });
  pen.drawImage(image, 0, 0, w, h);
  const data = pen.getImageData(0, 0, w, h), px = data.data;
  const [r, g, b] = px, seen = new Uint8Array(w * h), queue = [];
  const visit = i => {
    if (seen[i]) return;
    const p = i * 4;
    if (Math.abs(px[p] - r) + Math.abs(px[p + 1] - g) + Math.abs(px[p + 2] - b) > 14) return;
    seen[i] = 1; queue.push(i);
  };
  for (let x = 0; x < w; x++) { visit(x); visit((h - 1) * w + x); }
  for (let y = 0; y < h; y++) { visit(y * w); visit(y * w + w - 1); }
  while (queue.length) {
    const i = queue.pop(), x = i % w;
    if (x) visit(i - 1);
    if (x < w - 1) visit(i + 1);
    if (i >= w) visit(i - w);
    if (i < w * (h - 1)) visit(i + w);
  }
  let left = w, right = 0, top = h, bottom = 0;
  for (let i = 0; i < seen.length; i++) {
    if (seen[i]) { px[i * 4 + 3] = 0; continue; }
    const x = i % w, y = (i - x) / w;
    left = Math.min(left, x); right = Math.max(right, x); top = Math.min(top, y); bottom = Math.max(bottom, y);
  }
  if (right < left) return url;
  pen.putImageData(data, 0, 0);
  const cut = document.createElement('canvas');
  cut.width = right - left + 1; cut.height = bottom - top + 1;
  cut.getContext('2d').drawImage(canvas, -left, -top);
  return cut.toDataURL();
}
