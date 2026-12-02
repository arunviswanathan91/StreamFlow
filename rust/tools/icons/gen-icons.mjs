// Generate rust/crates/sf-app/src/ui/icons.rs from the demo's original 20 px icon family
// (rust/tools/icons/icons.svg). Curves and arcs are flattened into polylines; dots stay filled circles.
// Usage (from the repo root): node rust/tools/icons/gen-icons.mjs rust/tools/icons/icons.svg rust/crates/sf-app/src/ui/icons.rs
import fs from 'node:fs';
const [src, dst] = process.argv.slice(2);
const svg = fs.readFileSync(src, 'utf8');
const r2 = (v) => { const x = Math.round(v * 100) / 100; return Number.isInteger(x) ? x.toFixed(1) : String(x); };
const attr = (s, n) => { const m = s.match(new RegExp(`\\b${n}="([^"]*)"`)); return m ? m[1] : null; };

function arcPoints(x1, y1, rx, ry, phi, fa, fs, x2, y2) {
  // SVG endpoint arc -> centre parameterisation (F.6.5), sampled
  const rad = (phi * Math.PI) / 180, cos = Math.cos(rad), sin = Math.sin(rad);
  const dx = (x1 - x2) / 2, dy = (y1 - y2) / 2;
  const x1p = cos * dx + sin * dy, y1p = -sin * dx + cos * dy;
  rx = Math.abs(rx); ry = Math.abs(ry);
  const lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
  if (lam > 1) { rx *= Math.sqrt(lam); ry *= Math.sqrt(lam); }
  const num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
  const den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
  let co = Math.sqrt(Math.max(0, num / den));
  if (fa === fs) co = -co;
  const cxp = (co * rx * y1p) / ry, cyp = (-co * ry * x1p) / rx;
  const cx = cos * cxp - sin * cyp + (x1 + x2) / 2, cy = sin * cxp + cos * cyp + (y1 + y2) / 2;
  const ang = (ux, uy, vx, vy) => { const a = Math.atan2(ux * vy - uy * vx, ux * vx + uy * vy); return a; };
  const t1 = ang(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry);
  let dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
  if (!fs && dt > 0) dt -= 2 * Math.PI;
  if (fs && dt < 0) dt += 2 * Math.PI;
  const n = Math.max(6, Math.ceil(Math.abs(dt) / (Math.PI / 10)));
  const pts = [];
  for (let i = 1; i <= n; i++) {
    const t = t1 + (dt * i) / n;
    pts.push([cos * rx * Math.cos(t) - sin * ry * Math.sin(t) + cx, sin * rx * Math.cos(t) + cos * ry * Math.sin(t) + cy]);
  }
  return pts;
}

function parsePath(d) {
  const toks = d.match(/[a-zA-Z]|-?\d*\.?\d+(?:e-?\d+)?/g);
  const subs = [];
  let cur = null, x = 0, y = 0, sx = 0, sy = 0, lastC = null, i = 0, cmd = null;
  const num = () => parseFloat(toks[i++]);
  const isNum = () => i < toks.length && !/^[a-zA-Z]$/.test(toks[i]);
  const start = (nx, ny) => { cur = { pts: [[nx, ny]], closed: false }; subs.push(cur); x = sx = nx; y = sy = ny; };
  const lineTo = (nx, ny) => { cur.pts.push([nx, ny]); x = nx; y = ny; };
  const cubic = (x1, y1, x2, y2, ex, ey) => {
    for (let k = 1; k <= 10; k++) {
      const t = k / 10, mt = 1 - t;
      cur.pts.push([mt ** 3 * x + 3 * mt * mt * t * x1 + 3 * mt * t * t * x2 + t ** 3 * ex, mt ** 3 * y + 3 * mt * mt * t * y1 + 3 * mt * t * t * y2 + t ** 3 * ey]);
    }
    lastC = [x2, y2]; x = ex; y = ey;
  };
  while (i < toks.length) {
    if (!isNum()) cmd = toks[i++];
    const rel = cmd === cmd.toLowerCase();
    const C = cmd.toUpperCase();
    if (C !== 'C' && C !== 'S') lastC = null;
    if (C === 'M') { const a = num(), b = num(); start(rel ? x + a : a, rel ? y + b : b); cmd = rel ? 'l' : 'L'; }
    else if (C === 'L') { const a = num(), b = num(); lineTo(rel ? x + a : a, rel ? y + b : b); }
    else if (C === 'H') { const a = num(); lineTo(rel ? x + a : a, y); }
    else if (C === 'V') { const a = num(); lineTo(x, rel ? y + a : a); }
    else if (C === 'C') { const v = [num(), num(), num(), num(), num(), num()]; if (rel) for (let k = 0; k < 6; k += 2) { v[k] += x; v[k + 1] += y; } cubic(...v); }
    else if (C === 'S') { const v = [num(), num(), num(), num()]; if (rel) for (let k = 0; k < 4; k += 2) { v[k] += x; v[k + 1] += y; } const r1 = lastC ? [2 * x - lastC[0], 2 * y - lastC[1]] : [x, y]; cubic(r1[0], r1[1], ...v); }
    else if (C === 'A') {
      const rx = num(), ry = num(), phi = num();
      // flags can be glued: "011" etc.
      const flag = () => { let t = toks[i]; if (t.length > 1 && /^[01]/.test(t)) { toks[i] = t.slice(1); return +t[0]; } i++; return +t; };
      const fa = flag(), fs = flag();
      let ex = num(), ey = num();
      if (rel) { ex += x; ey += y; }
      for (const p of arcPoints(x, y, rx, ry, phi, fa, fs, ex, ey)) cur.pts.push(p);
      x = ex; y = ey;
    }
    else if (C === 'Z') { cur.closed = true; x = sx; y = sy; }
    else throw new Error('unsupported path command ' + cmd + ' in ' + d);
  }
  return subs;
}

const out = [];
const re = /<symbol id="i-([^"]+)"([^>]*)>([\s\S]*?)<\/symbol>/g;
let m;
while ((m = re.exec(svg))) {
  const [, id, symAttrs, body] = m;
  const symFill = attr(symAttrs, 'fill') === 'currentColor';
  const prims = [];
  const elRe = /<(path|rect|circle|ellipse)\b([^>]*?)\/?>/g;
  let e;
  while ((e = elRe.exec(body))) {
    const [, tag, a] = e;
    const fillAttr = attr(a, 'fill');
    const filled = fillAttr === 'currentColor' || (fillAttr === null && symFill);
    const dashed = !!attr(a, 'stroke-dasharray');
    if (tag === 'path') {
      for (const s of parsePath(attr(a, 'd'))) prims.push(`P::Line(&[${s.pts.map(([px, py]) => `(${r2(px)}, ${r2(py)})`).join(', ')}], ${s.closed}, ${dashed})`);
    } else if (tag === 'rect') {
      prims.push(`P::Rect(${r2(+attr(a, 'x'))}, ${r2(+attr(a, 'y'))}, ${r2(+attr(a, 'width'))}, ${r2(+attr(a, 'height'))}, ${r2(+(attr(a, 'rx') || 0))}, ${dashed}, ${filled})`);
    } else if (tag === 'circle') {
      prims.push(`P::Circle(${r2(+attr(a, 'cx'))}, ${r2(+attr(a, 'cy'))}, ${r2(+attr(a, 'r'))}, ${filled})`);
    } else if (tag === 'ellipse') {
      const cx = +attr(a, 'cx'), cy = +attr(a, 'cy'), rx = +attr(a, 'rx'), ry = +attr(a, 'ry');
      const rot = (attr(a, 'transform') || '').match(/rotate\((-?[\d.]+)/);
      const ang = rot ? (+rot[1] * Math.PI) / 180 : 0;
      const pts = [];
      for (let k = 0; k < 28; k++) { const t = (2 * Math.PI * k) / 28; const ex = rx * Math.cos(t), ey = ry * Math.sin(t); pts.push([cx + ex * Math.cos(ang) - ey * Math.sin(ang), cy + ex * Math.sin(ang) + ey * Math.cos(ang)]); }
      prims.push(`P::Line(&[${pts.map(([px, py]) => `(${r2(px)}, ${r2(py)})`).join(', ')}], true, false)`);
    }
  }
  const name = id.split('-').map((w) => (/^\d/.test(w) ? 'N' + w : w[0].toUpperCase() + w.slice(1))).join('');
  out.push({ id, name, prims });
}

let rs = `//! The StreamFLOW icon family: original 20 x 20 line icons (1.5 px stroke) drawn with the painter, so they need no
//! font and follow the theme's colour. GENERATED from rust/tools/icons/icons.svg by rust/tools/icons/gen-icons.mjs; edit the
//! SVG and regenerate rather than editing the tables by hand.

use eframe::egui::{self, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
${out.map((o) => `    ${o.name},`).join('\n')}
}

enum P {
    /// Points on the 20 x 20 grid, closed, dashed.
    Line(&'static [(f32, f32)], bool, bool),
    /// x, y, w, h, corner radius, dashed, filled.
    Rect(f32, f32, f32, f32, f32, bool, bool),
    /// cx, cy, r, filled.
    Circle(f32, f32, f32, bool),
}

fn shapes(i: Icon) -> &'static [P] {
    match i {
${out.map((o) => `        Icon::${o.name} => &[${o.prims.join(', ')}],`).join('\n')}
    }
}

/// Draw \`icon\` filling \`rect\` (square) in \`color\`.
pub fn paint(p: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 20.0;
    let o = rect.center() - Vec2::splat(10.0 * s);
    let at = |x: f32, y: f32| Pos2::new(o.x + x * s, o.y + y * s);
    let stroke = Stroke::new((1.5 * s).max(1.0), color);
    let dashed = |pts: Vec<Pos2>| Shape::dashed_line(&pts, stroke, 2.0 * s, 2.0 * s);
    for prim in shapes(icon) {
        match *prim {
            P::Line(pts, closed, dash) => {
                let mut v: Vec<Pos2> = pts.iter().map(|&(x, y)| at(x, y)).collect();
                if dash {
                    if closed {
                        v.push(v[0]);
                    }
                    p.extend(dashed(v));
                } else if closed {
                    p.add(Shape::closed_line(v, stroke));
                } else {
                    p.add(Shape::line(v, stroke));
                }
            }
            P::Rect(x, y, w, h, r, dash, fill) => {
                let rr = Rect::from_min_size(at(x, y), Vec2::new(w * s, h * s));
                if fill {
                    p.rect_filled(rr, r * s, color);
                } else if dash {
                    let c = [rr.left_top(), rr.right_top(), rr.right_bottom(), rr.left_bottom(), rr.left_top()];
                    p.extend(dashed(c.to_vec()));
                } else {
                    p.rect_stroke(rr, r * s, stroke);
                }
            }
            P::Circle(cx, cy, r, fill) => {
                if fill {
                    p.circle_filled(at(cx, cy), r * s, color);
                } else {
                    p.circle_stroke(at(cx, cy), r * s, stroke);
                }
            }
        }
    }
}

/// An icon-only button of \`size\` points with a hover fill; \`on\` draws it as pressed.
pub fn button(ui: &mut Ui, icon: Icon, size: f32, on: bool, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let enabled = ui.is_enabled();
    if on {
        ui.painter().rect_filled(rect, 4.0, super::theme::accent_dim());
        ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0_f32, super::theme::accent()));
    } else if resp.hovered() && enabled {
        ui.painter().rect_filled(rect, 4.0, super::theme::hover());
    }
    let color = if !enabled { super::theme::faint() } else if on || resp.hovered() { super::theme::text() } else { super::theme::muted() };
    paint(ui.painter(), rect.shrink(size * 0.18), icon, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// A small close button (tabs, graph headers): it turns red on hover so it is clear what a click will do.
pub fn close_button(ui: &mut Ui, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    let hot = resp.hovered();
    if hot {
        let fill = if super::theme::is_dark() { Color32::from_rgb(0x5A, 0x27, 0x30) } else { Color32::from_rgb(0xF6, 0xD6, 0xD9) };
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let color = if hot { if super::theme::is_dark() { Color32::from_rgb(0xF2, 0x8A, 0x98) } else { Color32::from_rgb(0xB4, 0x23, 0x2F) } } else { super::theme::muted() };
    paint(ui.painter(), rect.shrink(4.0), Icon::Close, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// Every icon (for the icon sheet and tests).
pub const ALL: [Icon; ${out.length}] = [${out.map((o) => `Icon::${o.name}`).join(', ')}];
`;
fs.writeFileSync(dst, rs);
console.log(`${out.length} icons, ${out.reduce((a, o) => a + o.prims.length, 0)} shapes -> ${dst}`);
