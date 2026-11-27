import { useEffect, useRef, useState } from "react";
import { DirectionalLight, HemisphereLight, PerspectiveCamera, Scene, WebGLRenderer } from "three";
import { buildAvatar, disposeAvatar, type AvatarModel } from "../avatar/model";
import type { AvatarConfig } from "../lib/types";
import AvatarFallback from "./AvatarFallback";

type Props = { config: AvatarConfig; accent: string; follow?: boolean };

type Stage = {
  renderer: WebGLRenderer;
  scene: Scene;
  camera: PerspectiveCamera;
  rim: DirectionalLight;
  model: AvatarModel | null;
  frame: number;
  target: { x: number; y: number };
  introStart: number;
};

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/**
 * Mascotte 3D. Per non pesare, la scena viene ridisegnata solo quando serve:
 * all'ingresso, quando cambia l'aspetto e mentre la testa segue il puntatore.
 * A riposo non c'è nessun ciclo di animazione attivo.
 */
export default function Avatar3D({ config, accent, follow = true }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const stage = useRef<Stage | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!canvas.current || !box.current) return;
    let renderer: WebGLRenderer;
    try {
      renderer = new WebGLRenderer({ canvas: canvas.current, antialias: true, alpha: true, powerPreference: "low-power" });
    } catch {
      setFailed(true);
      return;
    }
    renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
    const scene = new Scene();
    const camera = new PerspectiveCamera(28, 1, 0.1, 50);
    camera.position.set(0, 0.25, 8.6);
    camera.lookAt(0, -0.1, 0);
    scene.add(new HemisphereLight(0xffffff, 0xd5e0e6, 1.25));
    const key = new DirectionalLight(0xffffff, 1.7);
    key.position.set(2.5, 4, 5);
    const rim = new DirectionalLight(0xffffff, 0.9);
    rim.position.set(-3, 2, -4);
    scene.add(key, rim);

    const s: Stage = { renderer, scene, camera, rim, model: null, frame: 0, target: { x: 0, y: 0 }, introStart: performance.now() };
    stage.current = s;

    const tick = (now: number) => {
      s.frame = 0;
      if (!s.model) return;
      let moving = false;

      const t = reducedMotion() ? 1 : Math.min((now - s.introStart) / 900, 1);
      const eased = 1 - Math.pow(1 - t, 3);
      s.model.figure.rotation.y = (1 - eased) * -0.9;
      s.model.figure.scale.setScalar(0.86 + 0.14 * eased);
      if (t < 1) moving = true;

      const head = s.model.head.rotation;
      const dx = s.target.x - head.y;
      const dy = s.target.y - head.x;
      if (Math.abs(dx) > 0.002 || Math.abs(dy) > 0.002) {
        head.y += dx * 0.12;
        head.x += dy * 0.12;
        moving = true;
      }
      renderer.render(scene, camera);
      if (moving) s.frame = requestAnimationFrame(tick);
    };
    const invalidate = () => {
      if (!s.frame) s.frame = requestAnimationFrame(tick);
    };
    (s as Stage & { invalidate: () => void }).invalidate = invalidate;

    const resize = new ResizeObserver(() => {
      const { width, height } = box.current!.getBoundingClientRect();
      if (!width || !height) return;
      renderer.setSize(width, height, false);
      camera.aspect = width / height;
      camera.updateProjectionMatrix();
      invalidate();
    });
    resize.observe(box.current);

    const onPointer = (e: PointerEvent) => {
      if (!follow || reducedMotion() || e.pointerType === "touch") return;
      const r = box.current!.getBoundingClientRect();
      const nx = (e.clientX - (r.left + r.width / 2)) / window.innerWidth;
      const ny = (e.clientY - (r.top + r.height * 0.35)) / window.innerHeight;
      s.target.x = Math.max(-0.45, Math.min(0.45, nx * 1.4));
      s.target.y = Math.max(-0.2, Math.min(0.28, ny * 0.9));
      invalidate();
    };
    window.addEventListener("pointermove", onPointer, { passive: true });
    const onLost = (e: Event) => {
      e.preventDefault();
      setFailed(true);
    };
    canvas.current.addEventListener("webglcontextlost", onLost);

    return () => {
      window.removeEventListener("pointermove", onPointer);
      resize.disconnect();
      cancelAnimationFrame(s.frame);
      if (s.model) disposeAvatar(s.model);
      renderer.dispose();
      stage.current = null;
    };
  }, [follow]);

  // Ricostruisce il modello quando cambia l'aspetto o il colore delle luci.
  useEffect(() => {
    const s = stage.current as (Stage & { invalidate?: () => void }) | null;
    if (!s) return;
    const previous = s.model;
    const model = buildAvatar(config, accent);
    if (previous) {
      model.head.rotation.copy(previous.head.rotation);
      s.scene.remove(previous.root);
      disposeAvatar(previous);
    }
    s.rim.color.set(accent);
    s.scene.add(model.root);
    s.model = model;
    s.invalidate?.();
  }, [config, accent, failed, follow]);

  if (failed) return <AvatarFallback config={config} accent={accent} />;
  return (
    <div ref={box} className="avatar3d">
      <canvas ref={canvas} aria-hidden="true" />
    </div>
  );
}
