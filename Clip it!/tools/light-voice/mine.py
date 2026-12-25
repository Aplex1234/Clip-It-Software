# collect the real-talk windows that come closest to fooling a model
import sys,glob,numpy as np,torch,pickle
from snet import SNet
def main(ck,out,th=.08,cap=40):
    ns=[]
    for p in ck.split(','): s=torch.load(p);n=SNet(s['p.bias'].shape[0]).cuda();n.load_state_dict(s);ns.append(n.eval())
    H=[];tot=0;big=0
    for f in sorted(glob.glob('shn/*.npy')):
        x=np.load(f);tot+=len(x)
        with torch.no_grad(): p=sum(torch.softmax(n(torch.tensor(x).cuda().float()),2) for n in ns)/len(ns)
        q=torch.maximum(torch.maximum(p[...,1:4].sum(2),p[...,4:6].sum(2)),p[...,6]).amax(1).cpu().numpy();big+=(q>.5).sum();H.append(x[q>th])
    H=np.concatenate(H);H=H[np.random.default_rng(0).permutation(len(H))];print('windows',tot,'over .5:',big,'hard kept',len(H))
    for i in range(0,len(H)-47,96): np.save(f'{out}_{i//96}.npy',H[i:i+96]);pickle.dump([[] for _ in H[i:i+96]],open(f'{out}_{i//96}.pkl','wb'))
if __name__=='__main__': import os;os.makedirs('shh',exist_ok=True);main(sys.argv[1],'shh/'+sys.argv[2])
