import sys,time,glob,pickle,numpy as np,torch
from snet import SNet,loss,targets
def run(shards,passes,out,h=64,seed=0,lr=3e-3,init=None,ex=(),exrep=1,quiet=False):
    torch.manual_seed(seed);rg=np.random.default_rng(seed);n=SNet(h).cuda()
    if init: n.load_state_dict(torch.load(init))
    op=torch.optim.AdamW(n.parameters(),lr,weight_decay=.03);L=list(shards)*passes+list(ex)*exrep;rg.shuffle(L);T=len(L)*2;sch=torch.optim.lr_scheduler.OneCycleLR(op,lr,T,pct_start=.12);t=time.time();m=0;n.train();ema={k:v.clone() for k,v in n.state_dict().items()}
    for i,s in enumerate(L):
        f=torch.tensor(np.load(s+'.npy')).cuda().float();ev=pickle.load(open(s+'.pkl','rb'));o=rg.permutation(len(f));H=len(f)//2
        for q in(o[:H],o[H:]):
            x=f[torch.tensor(q).cuda()];l=loss(n(x),targets([ev[k] for k in q],x.shape[1]));op.zero_grad();l.backward();torch.nn.utils.clip_grad_norm_(n.parameters(),1.);op.step();sch.step();m=.98*m+.02*float(l.detach())
            for k,v in n.state_dict().items(): ema[k].lerp_(v,.01)
        if not quiet and i%100==99: print(i+1,'/',len(L),round(m/(1-.98**(2*i+2)),3),round(time.time()-t),'s',flush=True)
    torch.save(ema,out)
if __name__=='__main__':
    S=[p[:-4] for p in sorted(glob.glob('sh/*.pkl'))];print(len(S),'shards');run(S,int(sys.argv[1]),sys.argv[2],seed=int(sys.argv[3]),h=int(sys.argv[4]) if len(sys.argv)>4 else 64)
