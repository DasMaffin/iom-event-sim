// Runs many simulations on every CPU core: one Web Worker per core, each pulling the next
// batch from a shared queue, so faster cores simply do more. Where workers can't start
// (very old browsers), the batches run here, yielding between them to keep the page alive.

export const STATS = 5;                 // per run: wave, waves cleared, kills, coins, seconds
const BATCH = 100;                      // runs per job: small enough to balance, big enough to be cheap

function startWorker(combatJson) {
  return new Promise((resolve, reject) => {
    const w = new Worker(new URL('./sim-worker.js', import.meta.url), { type: 'module' });
    const timer = setTimeout(() => { w.terminate(); reject(new Error('worker did not start')); }, 20000);
    w.onmessage = (e) => {
      clearTimeout(timer);
      w.onmessage = null;
      if (e.data.ready) resolve(w);
      else { w.terminate(); reject(new Error(e.data.error)); }
    };
    w.onerror = (e) => { clearTimeout(timer); w.terminate(); reject(e); };
    w.postMessage({ init: combatJson });
  });
}

function workerRunner(w) {
  return (job) => new Promise((resolve, reject) => {
    w.onmessage = (e) => (e.data.error ? reject(new Error(e.data.error)) : resolve(e.data.out));
    w.onerror = reject;
    w.postMessage({ job });
  });
}

export async function createPool(combat, sim) {
  const combatJson = JSON.stringify(combat);
  const size = Math.max(1, navigator.hardwareConcurrency || 4);
  let runners = [];
  let workers = [];
  if (typeof Worker !== 'undefined') {
    const started = await Promise.allSettled(Array.from({ length: size }, () => startWorker(combatJson)));
    workers = started.filter((s) => s.status === 'fulfilled').map((s) => s.value);
    runners = workers.map(workerRunner);
  }
  if (!runners.length) {
    const local = new sim.Sim(combatJson);
    runners = [async (job) => {
      await new Promise((r) => setTimeout(r));
      return local.run_many(job.bonuses, job.corrupted, job.seed0, job.count);
    }];
  }
  return {
    threads: workers.length || 1,
    inWorkers: workers.length > 0,
    // builds: [bonuses object, ...]. The same seeds for every build, so each build is compared
    // run by run against the same luck. Returns one Float64Array (runs x STATS) per build.
    async run(builds, runs, corrupted, seed0, onProgress) {
      const json = builds.map((b) => JSON.stringify(b));
      const results = builds.map(() => new Float64Array(runs * STATS));
      const jobs = [];
      for (let b = 0; b < builds.length; b++) {
        for (let off = 0; off < runs; off += BATCH) jobs.push({ b, off, count: Math.min(BATCH, runs - off) });
      }
      const total = runs * builds.length;
      let next = 0;
      let done = 0;
      await Promise.all(runners.map(async (runJob) => {
        while (next < jobs.length) {
          const j = jobs[next++];
          const out = await runJob({ bonuses: json[j.b], corrupted, seed0: seed0 + j.off, count: j.count });
          results[j.b].set(out, j.off * STATS);
          done += j.count;
          onProgress?.(done, total);
        }
      }));
      return results;
    },
  };
}
