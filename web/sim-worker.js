// One simulation worker: loads the WASM simulator, then runs blocks of seeds on request,
// every build of the block in turn.
import init, { Sim } from './pkg/iom_sim.js';

let sim;

onmessage = async (e) => {
  const m = e.data;
  try {
    if (m.init) {
      await init();
      sim = new Sim(m.init);
      postMessage({ ready: true });
      return;
    }
    const { builds, corrupted, seed0, count } = m.job;
    const per = count * 5;
    const out = new Float64Array(builds.length * per);
    builds.forEach((b, i) => out.set(sim.run_many(b, corrupted, seed0, count), i * per));
    postMessage({ out }, [out.buffer]);
  } catch (err) {
    postMessage({ error: String(err?.message ?? err) });
  }
};
