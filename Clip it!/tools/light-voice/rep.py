# catch rate + false saves per hour of unseen real talk
import sys,glob,re,numpy as np,torch,seval
from snet import SNet
torch.cuda.set_per_process_memory_fraction(.25)
def nets(c):
    r=[]
    for p in c.split(','): s=torch.load(p);n=SNet(s['p.bias'].shape[0]).cuda();n.load_state_dict(s);r.append(n.eval())
    return r
def talk(ns):
    D={}
    for f in sorted(glob.glob('sht/*.npy'),key=lambda f:(f.split('_')[1],int(f.split('_')[-1][:-4]))):
        with torch.no_grad(): x=torch.tensor(np.load(f)).cuda().float();p=sum(torch.softmax(n(x),2) for n in ns)/len(ns)
        D.setdefault(re.split(r'[\\/]',f)[-1].split('_')[1],[]).extend(p.cpu().numpy())
    return D
def rep(c,ths=(.3,.4,.5,.6,.7),sets=('held','held_gb')):
    ns=nets(c);D=talk(ns);S=[(s,seval.probs(ns,seval.feats(s)[0]),seval.feats(s)[1]) for s in sets];print('==',c)
    for th in ths:
        o=f'>{th} '
        for s,P,l in S:
            h=[any(k=='Clip' for _,k in seval.events(p,th)) for p in P];y=[z[1]=='P' for z in l];o+=f'{s} {np.mean([a for a,b in zip(h,y) if b]):.0%}/{np.mean([a for a,b in zip(h,y) if not b]):.0%} '
        t=0;hh=0
        for k,W in D.items(): n=sum(e[1]!='Cancel' for w in W for e in seval.events(w,th));hr=len(W)*7.36/3600;t+=n;hh+=hr;o+=f'| {k} {n/hr:.1f}/h '
        o+=f'| all {t/hh:.2f}/h ({hh:.1f} h)'
        print(o)
if __name__=='__main__':
    for c in sys.argv[1:]: rep(c)
