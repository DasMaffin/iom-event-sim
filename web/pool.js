// Runs many simulations on everything the device has: one Web Worker per CPU core, plus the
// GPU where WebGPU is available (gpu.js). They all pull blocks of seeds from one queue, so
// faster ones simply do more. Each block runs every build on the same device, so builds stay
// compared run by run against the same luck. Where workers can't start (very old browsers),
// the CPU blocks run here, yielding between them to keep the page alive.

import { createGpu } from './gpu.js';

export const STATS = 5;                 // per run: wave, waves cleared, kills, coins, seconds
const CPU_FIGHTS = 400;                 // fights per CPU block: small enough to balance, big enough to be cheap
const GPU_TARGET_MS = 150;              // GPU blocks are sized to take about this long
const VERSION = 'dev';                  // stamped with the commit on deploy, as in sim-worker.js
const STALE = 'The site was updated since this page was opened. Reload the page to run simulations.';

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
    w.postMessage({ init: combatJson, version: VERSION });
  });
}

function workerRunner(w) {
  return (job) => new Promise((resolve, reject) => {
    w.onmessage = (e) => (e.data.error ? reject(new Error(e.data.error)) : resolve(e.data.out));
    w.onerror = reject;
    w.postMessage({ job });
  });
}

export async function createPool(combat, sim, { gpu: useGpu = true } = {}) {
  const combatJson = JSON.stringify(combat);
  const size = Math.max(1, navigator.hardwareConcurrency || 4);
  let runners = [];
  let workers = [];
  const gpuStart = useGpu ? createGpu(combat).catch((err) => { console.warn('GPU unavailable:', err); return null; }) : null;
  if (typeof Worker !== 'undefined') {
    const started = await Promise.allSettled(Array.from({ length: size }, () => startWorker(combatJson)));
    workers = started.filter((s) => s.status === 'fulfilled').map((s) => s.value);
    if (started.some((s) => s.status === 'rejected' && s.reason?.message === 'stale')) {
      workers.forEach((w) => w.terminate());
      throw new Error(STALE);
    }
    runners = workers.map(workerRunner);
  }
  if (!runners.length) {
    const local = new sim.Sim(combatJson);
    runners = [async (job) => {
      await new Promise((r) => setTimeout(r));
      const out = new Float64Array(job.builds.length * job.count * STATS);
      job.builds.forEach((b, i) => out.set(local.run_many(b, job.corrupted, job.seed0, job.count), i * job.count * STATS));
      return out;
    }];
  }
  const gpu = gpuStart ? await gpuStart : null;
  const pool = {
    threads: workers.length || 1,
    inWorkers: workers.length > 0,
    gpu: gpu?.name ?? null,
    useGpu: !!gpu,
    useCpu: true,
    last: null,                       // runs done by each in the last call: { cpu, gpu }
    // builds: [{bonuses, snow}, ...]. Returns one Float64Array (runs x STATS) per build.
    async run(builds, runs, corrupted, seed0, onProgress) {
      const json = builds.map((b) => JSON.stringify(b));
      const results = builds.map(() => new Float64Array(runs * STATS));
      const nb = builds.length;
      let next = 0;
      let done = 0;
      const share = { cpu: 0, gpu: 0 };
      const take = (n) => {
        const count = Math.min(n, runs - next);
        if (count <= 0) return null;
        const off = next;
        next += count;
        return { off, count };
      };
      const place = (out, off, count) => {
        for (let b = 0; b < nb; b++) {
          results[b].set(out.subarray(b * count * STATS, (b + 1) * count * STATS), off * STATS);
        }
        done += count * nb;
        onProgress?.(done, runs * nb);
      };
      const cpuJob = (j) => runners[0]({ builds: json, corrupted, seed0: seed0 + j.off, count: j.count });
      const gpuOn = gpu && pool.useGpu && !gpu.lost;
      const tasks = [];
      if (pool.useCpu || !gpuOn) {
        const cpuBlock = Math.max(4, Math.ceil(CPU_FIGHTS / nb));
        tasks.push(...runners.map(async (runJob) => {
          for (let j; (j = take(cpuBlock));) {
            const out = await runJob({ builds: json, corrupted, seed0: seed0 + j.off, count: j.count });
            place(out, j.off, j.count);
            share.cpu += j.count * nb;
          }
        }));
      }
      if (gpuOn) {
        tasks.push((async () => {
          let block = Math.max(8, Math.ceil(256 / nb)); // the first block is small: it measures the GPU
          for (let j; (j = take(block));) {
            const t0 = performance.now();
            let out;
            try {
              out = await gpu.run(builds, corrupted, seed0 + j.off, j.count);
            } catch (err) {
              // hand the block to the CPU and stop using the GPU
              console.warn('GPU failed, using the CPU only:', err);
              pool.useGpu = false;
              pool.gpuError = String(err?.message ?? err);
              place(await cpuJob(j), j.off, j.count);
              share.cpu += j.count * nb;
              for (let k; (k = take(Math.max(4, Math.ceil(CPU_FIGHTS / nb))));) {
                place(await cpuJob(k), k.off, k.count);
                share.cpu += k.count * nb;
              }
              return;
            }
            const ms = performance.now() - t0;
            place(out, j.off, j.count);
            share.gpu += j.count * nb;
            block = Math.max(8, Math.min(1 << 16, Math.round(j.count * GPU_TARGET_MS / Math.max(1, ms))));
          }
        })());
      }
      await Promise.all(tasks);
      pool.last = share;
      return results;
    },
  };
  return pool;
}
