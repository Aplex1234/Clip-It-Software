# One shared copy of all audio on disk; helpers map it instead of loading it.
import numpy as np,glob,soundfile as sf,pickle,scene
def put(name,items):
    o=0;ix=[]
    with open(f'pk_{name}.bin','wb') as f:
        for x,m in items: f.write(x.astype(np.int16).tobytes());ix.append((o,len(x),m));o+=len(x)
    pickle.dump(ix,open(f'pk_{name}.pkl','wb'));print(name,len(ix),round(o/16000/60),'min')
i16=lambda p:sf.read(p,dtype='int16')[0]
D=[d for f in sorted(glob.glob('raw/*.npy')) for d in np.load(f,allow_pickle=True)]
put('cmd',[(x,(scene.lab(c,t),e,who.startswith('kok'))) for x,c,e,who,t in D])
put('sp',[(i16(p),i%2==1) for i,p in enumerate(sorted(glob.glob('real/*.wav')))])
put('noise',[(i16(p),p.replace('\\','/').split('/')[-2]) for p in glob.glob('dl/x_demand/*/ch01.wav')])
