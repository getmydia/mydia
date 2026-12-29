// Lays the scenes of a film end to end. The renderer calls `seek(seconds)` and
// takes a picture, once per frame.
import { loaded } from "/film/kit.js";

const film = (await import(`/film/${window.FILM}.js`)).default;
const root = document.getElementById("root");

const gl = document.getElementById("glass").getContext("webgl", { preserveDrawingBuffer: true });
const program = gl.createProgram();
for (const [type, source] of [
  [gl.VERTEX_SHADER, "attribute vec2 p; void main() { gl_Position = vec4(p, 0., 1.); }"],
  [gl.FRAGMENT_SHADER, await (await fetch("/glass.frag")).text()],
]) {
  const shader = gl.createShader(type);
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  gl.attachShader(program, shader);
}
gl.linkProgram(program);
gl.useProgram(program);
gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
const corner = gl.getAttribLocation(program, "p");
gl.enableVertexAttribArray(corner);
gl.vertexAttribPointer(corner, 2, gl.FLOAT, false, 0, 0);
gl.uniform2f(gl.getUniformLocation(program, "r"), 640, 360);
const time = gl.getUniformLocation(program, "t");

let end = 0;
const scenes = film.map(([length, draw]) => {
  const start = end;
  end += length;
  return { start, length, draw, state: null };
});
await Promise.all([document.fonts.load("600 40px Outfit"), document.fonts.load("400 20px Inter")]);

window.seek = async (t) => {
  gl.uniform1f(time, t + 6);
  gl.drawArrays(gl.TRIANGLES, 0, 3);
  for (const scene of scenes) {
    const on = t >= scene.start && t < scene.start + scene.length;
    if (!on) {
      scene.state?.root.remove();
      scene.state = null;
      continue;
    }
    if (!scene.state) {
      const element = document.createElement("div");
      element.className = "scene";
      root.append(element);
      scene.state = { root: element };
    }
    scene.draw(scene.state, t - scene.start, scene.length);
  }
  await loaded();
};
window.SECONDS = end;
