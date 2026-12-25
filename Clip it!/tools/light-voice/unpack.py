import pyarrow.parquet as pq,soundfile as sf,io,numpy as np,re,sys,os
n=sys.argv[1];r=np.random.default_rng(len(n)*7+ord(n[-1]));t=0;drop=[]
if os.path.exists(f'neg_{n}.bin'): sys.exit()
with open(f'neg_{n}.tmp','wb') as f:
    for b in pq.ParquetFile(f'dl2/{n}.parquet').iter_batches(batch_size=32,columns=['audio','text']):
        for q in b.to_pylist():
            if re.search(r'\bclip|screen ?shot',q['text'].lower()): drop.append(q['text'][:60]);continue
            x,sr=sf.read(io.BytesIO(q['audio']['bytes']),dtype='float32');assert sr==16000
            if x.ndim>1:x=x.mean(1)
            m=np.sqrt((x**2).mean()) if len(x) else 0
            if m<1e-4: continue
            x=np.clip(x*.05/m,-1,1);x=np.concatenate([x,np.zeros(int(r.uniform(.05,.5)*16000),np.float32)]);f.write((x*32767).astype(np.int16).tobytes());t+=len(x)
os.replace(f'neg_{n}.tmp',f'neg_{n}.bin');print(n,round(t/16000/3600,2),'h; dropped for naming clips:',len(drop),drop[:3],flush=True)
