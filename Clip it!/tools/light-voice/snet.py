import torch,torch.nn as nn,torch.nn.functional as F
K=17
class SNet(nn.Module):
    """Runs along the encoder output. Each step sees only the past: 1.3 s of it."""
    def __init__(s,h=64,d=.15,nc=7):
        super().__init__();s.n=nn.LayerNorm(320);s.p=nn.Linear(320,h);s.c1=nn.Conv1d(h,h,K);s.c2=nn.Conv1d(h,h,K);s.o=nn.Linear(h,nc);s.d=nn.Dropout(d)
        with torch.no_grad(): s.o.bias[0]=4.
    def forward(s,x):
        h=torch.relu(s.p(s.n(x))).transpose(1,2);h=s.d(h)
        for c in(s.c1,s.c2): h=h+torch.relu(c(F.pad(h,(K-1,0))))
        return s.o(s.d(h).transpose(1,2))
T0=.06 # time of encoder step j is about j*.04+T0
def targets(ev,T):
    """per event: scene, step range, class; plus the steps that must stay quiet"""
    import numpy as np
    neg=np.ones((len(ev),T),np.float32);P=[];M=[]
    j=lambda t:max(0,min(T,int(round((t-T0)/.04))))
    for b,es in enumerate(ev):
        for te,c,ts in es:
            a,e=j(te-.08),j(te+.36);neg[b,j(te-.28):j(te+.7)]=0
            if e-a>=6: m=np.zeros(T,np.bool_);m[a:e]=1;P.append((b,c));M.append(m)
    return torch.tensor(neg).cuda(),torch.tensor(P or [(0,0)]).cuda(),torch.tensor(np.array(M or [np.zeros(T,np.bool_)])).cuda()
def loss(z,tg,w0=1.):
    """Best step just after each command must say so; every step away from commands must stay quiet."""
    neg,P,M=tg;lp=torch.log_softmax(z,2);l0=-lp[...,0];ln=(l0*neg*(.2+(1-(-l0).exp()).detach()*4)).sum()/len(z)/20
    q=lp[P[:,0]];ix=P[:,1][:,None,None].expand(-1,q.shape[1],1);on=q.gather(2,ix)[...,0].masked_fill(~M,-1e4);lq=-torch.logsumexp(on*2,1)/2
    # inside a command, the other answers are still wrong
    o=torch.logsumexp(q.scatter(2,ix,-1e4)[...,1:],2);lo=(torch.relu(o+2.5)*M).sum(1)/M.sum(1).clamp(min=1)
    ok=M.any(1).float();return ln*w0+((lq.clamp(max=50)+.3*lo)*ok).sum()/ok.sum().clamp(min=1)
