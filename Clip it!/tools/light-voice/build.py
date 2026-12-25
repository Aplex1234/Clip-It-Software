import numpy as np,soundfile as sf,glob,sys,random,os,time
from multiprocessing import Pool
R=16000
def load(p): return sf.read(p,dtype='float32')[0]
G={}
def init():
    import feat
    G['f']=feat;G['n']={p.split(os.sep)[-2]:load(p) for p in glob.glob('dl/x_demand/*/ch01.wav')}
    r=sorted(glob.glob('real/*.wav'));G['sp']=[load(p) for i,p in enumerate(r) if i%2==0][::4]
def cut(x,n,nr): 
    if len(x)<=n: return np.resize(x,n)
    a=nr.integers(0,len(x)-n);x=x[a:a+n];return x.astype(np.float32)/32768 if x.dtype==np.int16 else x
def rms(x): return float(np.sqrt((x**2).mean())+1e-9)
def bg(n,nr,held):
    k=nr.random();names=[x for x in G['n'] if (x=='TMETRO')==held]
    if k<.55: return cut(G['n'][names[nr.integers(len(names))]],n,nr)
    if k<.75: return cut(G['sp'][nr.integers(len(G['sp']))],n,nr)
    w=nr.normal(size=n).astype(np.float32)
    if k<.9: w=np.convolve(w,np.ones(nr.integers(2,40)),'same').astype(np.float32)
    else: # key and mouse clicks
        w*=.02
        for _ in range(nr.integers(2,10)): a=nr.integers(0,n-400);w[a:a+400]+=nr.normal(size=400)*np.exp(-np.arange(400)/nr.uniform(20,90))*nr.uniform(.5,3)
    return w
def shape(x,nr):
    if nr.random()<.6: s=nr.uniform(.87,1.16);x=np.interp(np.arange(0,len(x),s),np.arange(len(x)),x).astype(np.float32)
    else: s=1.
    if nr.random()<.3:
        t=nr.uniform(.05,.4);h=nr.normal(size=int(t*R))*np.exp(-6.9*np.arange(int(t*R))/(t*R));h*=nr.uniform(.05,.35)/np.sqrt((h**2).sum());h[0]=1
        n=len(x)+len(h);m=1<<int(np.ceil(np.log2(n)));x=np.fft.irfft(np.fft.rfft(x,m)*np.fft.rfft(h,m),m)[:len(x)].astype(np.float32)
    if nr.random()<.4:
        L=-(-len(x)//4096)*4096;F=np.fft.rfft(x,L);f=np.fft.rfftfreq(L,1/R);g=np.ones_like(f)
        if nr.random()<.6: c=nr.uniform(1800,6000);g/=1+(f/c)**nr.uniform(2,6)
        if nr.random()<.5: c=nr.uniform(80,350);g*=(f/c)**2/(1+(f/c)**2)
        g*=10**(np.interp(f,[0,500,1500,3500,8000],nr.normal(0,3,5))/20);x=np.fft.irfft(F*g,L)[:len(x)].astype(np.float32)
    return x,s
def window(x,end,nr,prev,held=False):
    """2 s ending `end` samples into x, padded with earlier speech or background."""
    n=32000;w=np.zeros(n,np.float32);a=max(0,end-n);y=x[a:min(end,len(x))];tail=max(0,end-len(x));p=n-tail-len(y);w[p:n-tail]=y
    lv=rms(x)
    if prev is not None and p>4000: q=prev/rms(prev)*lv;g=nr.integers(800,8000);q=q[-(p-min(g,p-1)):];w[p-min(g,p-1)-len(q):p-min(g,p-1)]+=q
    if nr.random()<.8: b=bg(n,nr,held);w+=b/rms(b)*lv*10**(-nr.uniform(0,28)/20)
    w*=10**(nr.uniform(-48,-14)/20)/max(1e-6,lv);w+=nr.normal(size=n).astype(np.float32)*10**(nr.uniform(-85,-65)/20)
    return np.clip(w,-1,1)
def work(a):
    f,seed,aug=a;nr=np.random.default_rng(seed);X=[];Y=[];M=[]
    D=list(np.load(f,allow_pickle=True));neg=[d for d in D if d[1]==0]
    for i,(x,c,e,who,text) in enumerate(D):
        held=who.startswith('kok') and int(who[3:])>=40
        x=x.astype(np.float32)/32768
        for k in range(aug):
            y,s=shape(x,nr);en=int(e/s);prev=neg[nr.integers(len(neg))][0].astype(np.float32)/32768 if nr.random()<.35 else None;l=c
            if c: 
                if nr.random()<.2: end=int(en*nr.uniform(.35,.62));l=0
                else: end=en+int(nr.uniform(.02,.55)*R)
            else: end=int(nr.uniform(.5,1)*en+nr.uniform(0,.5)*R)
            X.append(G['f'].enc(window(y,end,nr,prev,held)));Y.append(l);M.append((who,text,c,held))
    return np.stack(X),np.array(Y,np.int8),M
def realw(a):
    p,hop,aug,seed=a;nr=np.random.default_rng(seed);x=load(p);X=[]
    for e in range(32000,len(x),int(hop*R)):
        w=x[e-32000:e]
        if rms(w)<1e-4: continue
        if aug: w,_=shape(w,nr);w=window(w,len(w),nr,None)
        X.append(G['f'].enc(w))
    return np.stack(X)

if __name__=='__main__':
    t=time.time();mode=sys.argv[1]
    with Pool(int(sys.argv[2]),init) as p:
        if mode=='tts':
            fs=sorted(glob.glob('raw/*.npy'));r=p.map(work,[(f,i+7,3) for i,f in enumerate(fs)],1)
            np.save('tts_X.npy',np.concatenate([a for a,_,_ in r]));np.save('tts_Y.npy',np.concatenate([b for _,b,_ in r]));np.save('tts_M.npy',np.array(sum([c for *_,c in r],[]),dtype=object),allow_pickle=True)
        if mode=='real':
            r=sorted(glob.glob('real/*.wav'));tr=[x for i,x in enumerate(r) if i%2==0];te=[x for i,x in enumerate(r) if i%2]
            np.save('real_tr.npy',np.concatenate(p.map(realw,[(x,.7,True,i) for i,x in enumerate(tr)],1)))
        if mode=='realte':
            r=sorted(glob.glob('real/*.wav'));te=[x for i,x in enumerate(r) if i%2]
            np.save('real_te.npy',np.concatenate(p.map(realw,[(x,.3,False,0) for x in te],1)))
    print(mode,round(time.time()-t),'s')
