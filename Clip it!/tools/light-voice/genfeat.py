import sys,os,time,pickle,numpy as np,torch,scene
from multiprocessing import Pool
def main(a,b,B=96,workers=4,held=False,extra=None,d='sh'):
    from gpu import Enc
    torch.cuda.set_per_process_memory_fraction(.2);E=Enc();t=time.time();todo=[j for j in range(a,b) if not os.path.exists(f'{d}/{j}.pkl')];bad=0
    with Pool(workers,scene.init,(held,extra)) as p:
        for i,(j,(x,ev)) in enumerate(zip(todo,p.imap(scene.batch,[(j+77,B,held) for j in todo]))):
            for k in range(6):
                try:
                    f=E(torch.tensor(x).cuda().float(),scene.CH).half().cpu().numpy();break
                except Exception as e: bad+=1;print('retry',str(e)[-80:],flush=True);E=None;torch.cuda.empty_cache();time.sleep(4);E=Enc()
            np.save(f'{d}/{j}.npy',f);pickle.dump(ev,open(f'{d}/{j}.pkl','wb'))
            if i%20==19: print(i+1,round(time.time()-t),'s retries',bad,flush=True)
if __name__=='__main__': main(int(sys.argv[1]),int(sys.argv[2]))
