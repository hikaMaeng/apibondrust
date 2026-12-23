import { Box3, DoubleSide, Mesh, MeshBasicMaterial, PerspectiveCamera, Scene, Vector3, WebGLRenderer, LoadingManager } from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";

// See docs/mesh.md. Keep the downloaded GLB unchanged.
export async function preview(canvas: HTMLCanvasElement, blob: Blob) {
  const manager = new LoadingManager();
  manager.setURLModifier(() => { throw new Error("External GLB resources are not supported"); });
  const { scene: model, parser } = await new GLTFLoader(manager).parseAsync(await blob.arrayBuffer(), "");
  // A GLB with no materials gets a metallic glTF default that renders black without an environment.
  if (!parser.json.materials?.length) model.traverse(node => {
    if (!(node instanceof Mesh) || !node.geometry.hasAttribute("color")) return;
    for (const material of [node.material].flat()) material.dispose();
    node.material = new MeshBasicMaterial({ vertexColors: true, side: DoubleSide });
  });
  const bounds = new Box3().setFromObject(model);
  if (bounds.isEmpty()) throw new Error("Empty GLB");
  model.position.sub(bounds.getCenter(new Vector3()));
  const extent = bounds.getSize(new Vector3());
  const scene = new Scene();
  scene.add(model);
  const renderer = new WebGLRenderer({ canvas, alpha: true, antialias: true });
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
  const camera = new PerspectiveCamera(36, 1, 0.01, 100);
  const controls = new OrbitControls(camera, canvas);
  controls.enablePan = false;
  controls.minDistance = 0.4;
  controls.maxDistance = 8;
  const draw = () => renderer.render(scene, camera);
  function reset() {
    const span = Math.max(extent.y, extent.x / camera.aspect);
    camera.position.set(0, 0, extent.z / 2 + 0.54 * span / Math.tan(Math.PI / 10));
    controls.update();
    draw();
  }
  const resize = new ResizeObserver(() => {
    const { clientWidth: w, clientHeight: h } = canvas;
    if (!w || !h) return;
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    reset();
  });
  resize.observe(canvas);
  controls.addEventListener("change", draw);
  return {
    reset,
    dispose() {
      resize.disconnect();
      controls.dispose();
      model.traverse(node => {
        if (!(node instanceof Mesh)) return;
        node.geometry.dispose();
        for (const material of [node.material].flat()) material.dispose();
      });
      renderer.dispose();
    }
  };
}
