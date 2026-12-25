# Builds 7.4 s of simulated mic audio on the fly: speech, commands, near misses and noise, with the end time of every command.
import numpy as np,glob,re,build as B
from build import load,rms,shape
CH=23;N=(45+32*(CH-1))*160+0
PH=['clip that','clip it','save a clip','screenshot this','screenshot that','cancel'] # class = index+1
def lab(c,text):
    t=text.lower().replace('screen shot','screenshot').replace('’',"'")
    if c==0:
        if re.search(r"(don't|do not|never|cancel) (save a )?(clip|screenshot)",t): return 6
        return 0
    for i,p in enumerate(PH[:5]):
        if p in t: return i+1
S={}
def mp(n):
    import pickle;d=np.memmap(f'pk_{n}.bin',np.int16,'r');return [(d[o:o+l],m) for o,l,m in pickle.load(open(f'pk_{n}.pkl','rb'))]
def init(held=False,extra=None):
    S['n']={m:x for x,m in mp('noise')};S['sp']=[x for x,h in mp('sp') if h==held];B.G['n']=S['n'];B.G['sp']=S['sp'];S['c']={}
    for x,(c,e,k) in mp('cmd'):
        if k==held: S['c'].setdefault(c,[]).append((x,e))
    S['ex']=extra
def f32(x): return np.asarray(x,np.float32)/32768
def scene(nr,held=False):
    out=np.zeros(N,np.float32);ev=[];p=int(nr.uniform(.0,1.0)*16000)+(9600 if nr.random()<.5 else 0);tight=nr.random()<.5
    base=nr.uniform(-46,-14)
    while p<N-4000:
        k=nr.random();lv=10**((base+nr.normal(0,3))/20)
        if S['ex'] and nr.random()<.25: x,e,c=S['ex'][nr.integers(len(S['ex']))];x=x.copy()
        elif k<.42: # command
            c=int(nr.choice([1,2,3,4,5],p=[.3,.25,.17,.14,.14]));l=S['c'][c];x,e=l[nr.integers(len(l))];x=f32(x)
        elif k<.52: c=6;l=S['c'][6];x,e=l[nr.integers(len(l))];x=f32(x)
        elif k<.8: c=0;l=S['c'][0];x,e=l[nr.integers(len(l))];x=f32(x)
        else: c=0;q=S['sp'][nr.integers(len(S['sp']))];n=int(nr.uniform(.6,3)*16000);a=nr.integers(0,len(q)-n);x=f32(q[a:a+n]);e=n
        x,s=shape(x,nr);e=int(e/s);x=x/rms(x)*lv;m=min(len(x),N-p);out[p:p+m]+=x[:m]
        if c and p+e<N+3000: ev.append(((p+e)/16000,c,p/16000))
        p+=len(x)+int((nr.uniform(0,.35) if tight else nr.uniform(.1,1.6))*16000)
    if nr.random()<.8: b=B.bg(N,nr,held);out+=b/rms(b)*10**((base-nr.uniform(0,30))/20)
    out+=nr.normal(size=N).astype(np.float32)*10**(nr.uniform(-85,-65)/20)
    return np.clip(out,-1,1),ev
def batch(a):
    seed,n,held=a;nr=np.random.default_rng(seed);r=[scene(nr,held) for _ in range(n)];return np.stack([x for x,_ in r]).astype(np.float16),[e for _,e in r]
