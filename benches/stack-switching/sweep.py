import subprocess, time, sys, statistics
import os
W = os.environ.get("WASMTIME", os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "..", "target", "release", "wasmtime"))
FLAGS = ["--wasm", "stack-switching=y,function-references=y,exceptions=y,gc=y,reified-fibers=y"]
wat, fn = sys.argv[1], sys.argv[2]
Ns = [int(x) for x in sys.argv[3].split(",")]
REPS = int(sys.argv[4])

def run(n):
    best = float("inf")
    for _ in range(REPS):
        t0 = time.perf_counter()
        subprocess.run([W, "run", *FLAGS, "--invoke", fn, wat, str(n)],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
        t1 = time.perf_counter()
        best = min(best, t1 - t0)
    return best

print(f"{'N':>12}  {'best wall (ms)':>14}")
pts = []
for n in Ns:
    t = run(n)
    pts.append((n, t))
    print(f"{n:>12}  {t*1e3:>14.3f}")

# least-squares slope over the points (ns per iteration)
xs = [p[0] for p in pts]; ys = [p[1] for p in pts]
mx, my = statistics.mean(xs), statistics.mean(ys)
slope = sum((x-mx)*(y-my) for x, y in pts) / sum((x-mx)**2 for x in xs)
intercept = my - slope*mx
print(f"\nfixed overhead (intercept): {intercept*1e3:.3f} ms")
print(f"per-iteration slope:        {slope*1e9:.2f} ns")
# pairwise slopes as a linearity check
print("\npairwise slopes (ns/iter):")
for i in range(len(pts)-1):
    (n0,t0),(n1,t1) = pts[i], pts[i+1]
    print(f"  {n0} -> {n1}: {(t1-t0)/(n1-n0)*1e9:.2f}")
