# real talk only (no commands) with changing level and background; every window is a "stay quiet" example
import sys,os,time,pickle,glob,numpy as np,torch,scene,build as B
from multiprocessing import Pool
def one(a):
    j,name,idx,te=a;nr=np.random.default_rng(j+9000);d=np.memmap(name,np.int16,'r');o=np.zeros((len(idx),scene.N),np.float16)
    for i,k in enumerate(idx):
        s=k*scene.N if te else min(len(d)-scene.N,max(0,k*scene.N+int(nr.integers(-30000,30000))));x=scene.f32(d[s:s+scene.N]).copy();lv=-26 if te else nr.uniform(-46,-14)
        if not te:
            if nr.random()<.3: x,_=B.shape(x,nr);x=np.pad(x,(0,max(0,scene.N-len(x))))[:scene.N]
        x=x/(B.rms(x)+1e-6)*10**(lv/20)
        if not te:
            if nr.random()<.6: b=B.bg(scene.N,nr,False);x=x+b/B.rms(b)*10**((lv-nr.uniform(3,30))/20)
            x=x+nr.normal(size=scene.N).astype(np.float32)*10**(nr.uniform(-85,-65)/20)
        o[i]=np.clip(x,-1,1)
    return o
def main(kind,out,workers=5):
    from gpu import Enc
    os.makedirs(out,exist_ok=True);torch.cuda.set_per_process_memory_fraction(.2);E=Enc();t=time.time();jobs=[];done={os.path.basename(p)[:-4] for p in glob.glob(out+'/*.pkl')}
    for f in sorted(glob.glob(f'neg_{kind}_*.bin')):
        n=os.path.getsize(f)//2//scene.N-1;o=np.arange(n) if kind=='te' else np.random.default_rng(1).permutation(n);nm=os.path.basename(f)[4:-4]
        jobs+=[(f'{nm}_{a//96}',f,o[a:a+96]) for a in range(0,n,96) if f'{nm}_{a//96}' not in done]
    print(len(jobs),'jobs')
    with Pool(workers,scene.init,(False,None)) as p:
        for i,((nm,f,ix),x) in enumerate(zip(jobs,p.imap(one,[(i,f,ix,kind=='te') for i,(nm,f,ix) in enumerate(jobs)]))):
            for k in range(6):
                try: r=E(torch.tensor(x).cuda().float(),scene.CH).half().cpu().numpy();break
                except Exception as e: print('retry',str(e)[-80:],flush=True);E=None;torch.cuda.empty_cache();time.sleep(4);E=Enc()
            np.save(f'{out}/{nm}.npy',r);pickle.dump([[] for _ in r],open(f'{out}/{nm}.pkl','wb'))
            if i%25==24: print(i+1,round(time.time()-t),'s',flush=True)
if __name__=='__main__': main(sys.argv[1],sys.argv[2])
