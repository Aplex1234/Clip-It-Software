import sys,numpy as np,torch,soundfile as sf,glob,collections,re
from snet import SNet,T0
KIND=[None,'Clip','Clip','Clip','Screenshot','Screenshot','Cancel']
E=None
def enc(xs):
    """list of audio -> encoder steps, each run as one unbroken stream with 0.6 s of silence first"""
    global E
    if E is None:
        from gpu import Enc;E=Enc()
    out=[]
    o=sorted(range(len(xs)),key=lambda i:len(xs[i]));r=[None]*len(xs)
    big=max(map(len,xs))>16000*20;bs=6 if big else 48
    for a in range(0,len(o),bs):
        b=o[a:a+bs];n=max(len(xs[i]) for i in b)+9600+12000;ch=int(np.ceil((n/160-45)/32))+1;L=(45+32*(ch-1))*160;w=np.zeros((len(b),L),np.float32)
        for k,i in enumerate(b): w[k,9600:9600+len(xs[i])]=xs[i]
        with torch.no_grad(): f=E(torch.tensor(w).cuda(),ch).half().cpu()
        for k,i in enumerate(b): r[i]=f[k]
    return r
def probs(ns,fs):
    r=[]
    with torch.no_grad():
        for f in fs: x=torch.tensor(f)[None].cuda().float();r.append((sum(torch.softmax(n(x),2) for n in ns)/len(ns))[0].cpu().numpy())
    return r
def events(p,th,gap=12):
    """Same rule as the voice library: fires when a kind newly rises over th; the same kind can't fire again within gap steps."""
    k=np.stack([p[:,1:4].sum(1),p[:,4:6].sum(1),p[:,6]],1);o=[];fire=[-99]*3;prev=-1
    for i in range(len(k)):
        j=int(k[i].argmax());j=j if k[i,j]>th else -1
        if j>=0 and j!=prev and i-fire[j]>gap: o.append((i*.04+T0-.6,['Clip','Screenshot','Cancel'][j]));fire[j]=i
        prev=j
    return o
_c={}
def feats(name):
    import os,pickle
    if name in _c: return _c[name]
    if os.path.exists(f'ev_{name}.pkl'): _c[name]=pickle.load(open(f'ev_{name}.pkl','rb'));return _c[name]
    if name=='real':
        fs=[p for i,p in enumerate(sorted(glob.glob('real/*.wav'))) if i%2];r=enc([sf.read(p,dtype='float32')[0] for p in fs]),None
    else: l=[z.split('\t') for z in open(name+'.tsv').read().split('\n') if z];r=enc([sf.read(z[0],dtype='float32')[0] for z in l]),l
    r=([x.numpy() for x in r[0]],r[1]);pickle.dump(r,open(f'ev_{name}.pkl','wb'));_c[name]=r;return r
