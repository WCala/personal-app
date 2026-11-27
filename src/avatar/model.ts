// La mascotte è costruita in codice con poche forme semplici: nessun file da
// scaricare e circa 15 mila triangoli in tutto.

import {
  CapsuleGeometry,
  Color,
  CylinderGeometry,
  Group,
  LatheGeometry,
  Mesh,
  MeshStandardMaterial,
  SphereGeometry,
  TorusGeometry,
  Vector2,
  type BufferGeometry,
  type Material,
} from "three";
import type { AvatarConfig } from "../lib/types";

export type AvatarModel = { root: Group; figure: Group; head: Group };

const DARK = "#2b3a42";

export function buildAvatar(config: AvatarConfig, accent: string): AvatarModel {
  const materials = new Map<string, MeshStandardMaterial>();
  const mat = (color: string, opts: { roughness?: number; opacity?: number; glow?: number } = {}) => {
    const key = `${color}|${opts.roughness ?? 0.62}|${opts.opacity ?? 1}|${opts.glow ?? 0}`;
    let m = materials.get(key);
    if (!m) {
      m = new MeshStandardMaterial({
        color,
        roughness: opts.roughness ?? 0.62,
        metalness: 0,
        transparent: opts.opacity !== undefined,
        opacity: opts.opacity ?? 1,
        emissive: opts.glow ? color : "#000000",
        emissiveIntensity: opts.glow ?? 0,
      });
      materials.set(key, m);
    }
    return m;
  };
  const shade = (hex: string, amount: number) => `#${new Color(hex).multiplyScalar(amount).getHexString()}`;

  type Place = { p?: [number, number, number]; r?: [number, number, number]; s?: [number, number, number] };
  const add = (parent: Group, geometry: BufferGeometry, material: Material, place: Place = {}) => {
    const mesh = new Mesh(geometry, material);
    if (place.p) mesh.position.set(...place.p);
    if (place.r) mesh.rotation.set(...place.r);
    if (place.s) mesh.scale.set(...place.s);
    parent.add(mesh);
    return mesh;
  };
  const sphere = (r: number, w = 24, h = 16) => new SphereGeometry(r, w, h);

  const root = new Group();
  const figure = new Group();
  const head = new Group();
  root.add(figure);

  // --- Busto con felpa ---
  const top = mat(config.top, { roughness: 0.8 });
  const topDark = mat(shade(config.top, 0.82), { roughness: 0.8 });
  const profile = [
    [0, -1.62], [0.8, -1.62], [0.84, -1.2], [0.84, -0.8], [0.8, -0.5],
    [0.68, -0.3], [0.46, -0.16], [0.28, -0.08], [0.25, 0.02],
  ].map(([x, y]) => new Vector2(x, y));
  add(figure, new LatheGeometry(profile, 36), top, { s: [1.1, 1, 0.66] });
  for (const side of [-1, 1]) {
    add(figure, new CapsuleGeometry(0.25, 0.8, 6, 14), top, { p: [side * 0.86, -1.0, 0.03], r: [0, 0, side * 0.16] });
    // Cordini del cappuccio
    add(figure, new CylinderGeometry(0.018, 0.018, 0.44, 8), mat("#f4f6f7"), { p: [side * 0.12, -0.5, 0.56], r: [0.08, 0, 0] });
    add(figure, sphere(0.035, 10, 8), mat("#f4f6f7"), { p: [side * 0.12, -0.73, 0.575] });
  }
  add(figure, new TorusGeometry(0.37, 0.17, 12, 32), topDark, { p: [0, -0.03, -0.07], r: [Math.PI / 2 - 0.32, 0, 0], s: [1.18, 1, 1] });
  add(figure, new CylinderGeometry(0.2, 0.22, 0.3, 20), mat(shade(config.skin, 0.93)), { p: [0, 0.1, 0] });

  // --- Testa ---
  head.position.set(0, 0.86, 0);
  head.scale.setScalar(1.2);
  figure.add(head);
  const skin = mat(config.skin);
  add(head, sphere(0.7, 40, 30), skin, { s: [1, 1.05, 0.96] });
  const brow = mat(config.hairStyle === "nessuno" ? DARK : shade(config.hair, 0.7));
  for (const side of [-1, 1]) {
    add(head, sphere(0.13, 14, 12), skin, { p: [side * 0.68, -0.05, 0], s: [0.6, 1, 0.8] });
    add(head, sphere(0.125, 20, 16), mat("#ffffff", { roughness: 0.3 }), { p: [side * 0.25, 0.02, 0.6], s: [1, 1.15, 0.5] });
    add(head, sphere(0.075, 16, 12), mat("#3a2a22", { roughness: 0.3 }), { p: [side * 0.25, 0.02, 0.655], s: [1, 1.1, 0.5] });
    add(head, sphere(0.022, 8, 6), mat("#ffffff", { roughness: 0.2 }), { p: [side * 0.25 + 0.03, 0.06, 0.69] });
    add(head, new CapsuleGeometry(0.022, 0.16, 4, 8), brow, { p: [side * 0.25, 0.25, 0.63], r: [0, 0, Math.PI / 2 - side * 0.12] });
    add(head, sphere(0.09, 12, 10), mat("#f08a8a", { opacity: 0.35 }), { p: [side * 0.42, -0.17, 0.53], s: [1, 0.8, 0.3] });
  }
  add(head, sphere(0.06, 12, 10), mat(shade(config.skin, 0.92)), { p: [0, -0.12, 0.69] });
  add(head, new TorusGeometry(0.16, 0.024, 8, 24, Math.PI), mat("#a8434f"), { p: [0, -0.22, 0.63], r: [-0.25, 0, Math.PI] });

  // --- Capelli ---
  const hair = mat(config.hair, { roughness: 0.75 });
  // Sotto il cappellino restano solo i capelli che ne escono: niente ciuffi sopra la testa.
  const capOn = config.accessory === "cappellino";
  if (config.hairStyle !== "nessuno") {
    const cap = new SphereGeometry(0.74, 40, 20, 0, Math.PI * 2, 0, Math.PI * 0.56);
    add(head, cap, hair, { p: [0, 0.03, -0.03], r: [-0.62, 0, 0], s: [1.03, 1.07, 1.05] });
  }
  if (config.hairStyle === "caschetto") {
    add(head, sphere(0.74, 28, 20), hair, { p: [0, -0.14, -0.2], s: [1.04, 1, 0.9] });
    for (const side of [-1, 1]) {
      add(head, sphere(0.3, 20, 16), hair, { p: [side * 0.66, -0.3, 0.02], s: [0.62, 1.45, 1.05] });
    }
    if (!capOn) {
      add(head, sphere(0.3, 20, 14), hair, { p: [-0.22, 0.6, 0.4], r: [0.3, 0, 0.35], s: [1.75, 0.42, 0.7] });
      add(head, sphere(0.3, 20, 14), hair, { p: [0.4, 0.5, 0.36], r: [0.3, 0, -0.75], s: [1.1, 0.4, 0.7] });
    }
  } else if (config.hairStyle === "corti") {
    if (!capOn) add(head, sphere(0.3, 20, 14), hair, { p: [0.1, 0.63, 0.36], r: [0.3, 0, -0.18], s: [1.7, 0.42, 0.75] });
  } else if (config.hairStyle === "chignon") {
    add(head, sphere(0.3, 20, 16), hair, { p: capOn ? [0, 0.05, -0.8] : [0, 0.8, -0.28] });
    if (!capOn) add(head, sphere(0.3, 20, 14), hair, { p: [0, 0.62, 0.38], r: [0.3, 0, 0], s: [1.9, 0.4, 0.7] });
  } else if (config.hairStyle === "ricci") {
    const curl = sphere(0.23, 14, 10);
    for (let i = 0; i < 11; i++) {
      const a = (i / 11) * Math.PI * 2;
      if (capOn && Math.cos(a) > 0.25) continue;
      const y = capOn ? -0.02 - (i % 2) * 0.1 : 0.36 + (i % 2) * 0.08;
      add(head, curl, hair, { p: [Math.sin(a) * 0.64, y, Math.cos(a) * 0.58 - 0.05] });
    }
    for (let i = 0; i < 5 && !capOn; i++) {
      const a = (i / 5) * Math.PI * 2;
      add(head, curl, hair, { p: [Math.sin(a) * 0.3, 0.74, Math.cos(a) * 0.3 - 0.05] });
    }
  }

  // --- Accessorio ---
  const dark = mat(DARK, { roughness: 0.4 });
  if (config.accessory === "occhiali") {
    for (const side of [-1, 1]) {
      add(head, new TorusGeometry(0.17, 0.022, 8, 28), dark, { p: [side * 0.25, 0.02, 0.67] });
      add(head, new CylinderGeometry(0.018, 0.018, 0.34, 8), dark, { p: [side * 0.55, 0.03, 0.5], r: [Math.PI / 2 - 0.1, 0, -side * 0.42] });
    }
    add(head, new CylinderGeometry(0.02, 0.02, 0.17, 8), dark, { p: [0, 0.04, 0.68], r: [0, 0, Math.PI / 2] });
  } else if (config.accessory === "cappellino") {
    const capColor = mat(accent, { roughness: 0.7 });
    add(head, new SphereGeometry(0.79, 36, 16, 0, Math.PI * 2, 0, Math.PI * 0.44), capColor, { p: [0, 0.1, -0.02], r: [-0.2, 0, 0], s: [1.02, 1.05, 1.03] });
    add(head, new CylinderGeometry(0.46, 0.46, 0.05, 28, 1, false, -Math.PI / 2, Math.PI), capColor, { p: [0, 0.3, 0.62], r: [0.2, Math.PI / 2, 0], s: [1, 1, 1.25] });
  } else if (config.accessory === "cuffie") {
    add(head, new TorusGeometry(0.8, 0.045, 8, 36, Math.PI), dark, { p: [0, 0.02, 0] });
    for (const side of [-1, 1]) {
      add(head, new CylinderGeometry(0.2, 0.2, 0.14, 22), dark, { p: [side * 0.78, -0.04, 0], r: [0, 0, Math.PI / 2] });
      add(head, new CylinderGeometry(0.13, 0.13, 0.02, 22), mat(accent), { p: [side * 0.86, -0.04, 0], r: [0, 0, Math.PI / 2] });
    }
  }

  // --- Pedana, nel colore delle luci ---
  const light = `#${new Color(accent).lerp(new Color("#ffffff"), 0.45).getHexString()}`;
  add(root, new CylinderGeometry(1.42, 1.42, 0.13, 56), mat(light, { roughness: 0.4, opacity: 0.92, glow: 0.55 }), { p: [0, -1.69, 0] });
  add(root, new CylinderGeometry(1.3, 1.3, 0.02, 56), mat("#ffffff", { roughness: 0.3, opacity: 0.8, glow: 0.35 }), { p: [0, -1.62, 0] });

  return { root, figure, head };
}

export function disposeAvatar(model: AvatarModel) {
  const geometries = new Set<BufferGeometry>();
  const materials = new Set<Material>();
  model.root.traverse((o) => {
    if (o instanceof Mesh) {
      geometries.add(o.geometry);
      materials.add(o.material as Material);
    }
  });
  geometries.forEach((g) => g.dispose());
  materials.forEach((m) => m.dispose());
}
