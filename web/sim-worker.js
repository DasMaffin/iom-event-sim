// One simulation worker: loads the WASM simulator, then runs batches of seeds on request.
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
    const { bonuses, corrupted, seed0, count } = m.job;
    const out = sim.run_many(bonuses, corrupted, seed0, count);
    postMessage({ out }, [out.buffer]);
  } catch (err) {
    postMessage({ error: String(err?.message ?? err) });
  }
};
