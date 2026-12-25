# Raw dry speech for training: random voice, speed and delivery. Saves npz shards of (audio, class, phrase end, split, text).
import sherpa_onnx as so,numpy as np,random,sys,time,os
from multiprocessing import Pool
CLIP=["clip that","clip it","save a clip"];SHOT=["screenshot this","screenshot that","screen shot this"]
PRE=["","","","","Yo, ","Bro, ","Dude, ","Oh my god, ","Wait, ","Please ","Someone ","Quick, ","Hold on, ","Nah, ","Okay, ","No way, ","Guys, ","Let's go! ","Holy, ","Yeah ","Can you ","And ","Just "]
SUF=["That was insane.","Oh my god.","Did you see that?","Let's go!","Bro.","He's one shot.","I can't believe it.","Nice shot.","Push left.","Dude.","No way.","Behind you!"]
NEAR="Click that|Click it|Flip that|Flip it|Skip that|Skip it|Grab that|Keep it|Keep that|Quit it|Eclipse|Clipboard|Paper clip|Did you see that clip?|I clipped the wall|Nice clip|Save it|Save that|Take the ship|What is that?|Split it|Split that|My clip's empty|Drop that|Drop it|Clip the wings|Clip on the scope|Clean that up|Equip that|Equip it|Equip this one|Good trip that|Chip that shield|I got clipped|Clap for that|Glitch that|Slip that in|Quick, that way|Rip that guy|Tip that over|Kick it|Hit it|Cliff that way|Lit that up|Whip it|Zip it|Ship it|Strip that|Strip it|Pick that|Pick it up|Clips are full|New clip in the gun|Behind the cliff, that's him|Clip-on tie|Click this|Flip this|Clipping through the wall|Clipped him|That clip was good|Watch this clip|Post the clip|Send me the clip|Save a seat|Save a click|Save the last one|Say it again|Shave a bit|Save a trip|Let's see the clip|Which clip is it?|Clip it's empty|Cook it|Cook that|Creep it|Clear that|Clear it|Climb it|Climb that|Cut that|Cut it|Slap that|Lick it|Lick that|Script it|Stick it|Fix it|Get it|Got it|Stop that|Trip it|Drip that|Grip it|Crypt that|Klepto|Eclipse that|Club that|Loot that|Leave it|Leave that|Rip it|Dip it|Dip that|Clinic|Click hat|Player that|Clippers that|Lip that|Lip it".split('|')
NEARS="Screen this|Green shot|Scream at this|Scream that|What a shot|Shoot this|Shoot that|Shot this guy|Look at the screen|Share the screen|Screen share this|Great shot that|Nice shot there|Skin that|Check this|Check that|My screen shut off|Stream this|Stream that|Spring that|Look at this shot|He shot this|She shot that|The screenshot folder|I took a screenshot|Send the screenshot|Screenshots are off|Streets are this way|Preshot this|Headshot that|One shot this".split('|')
NOT=["Don't clip that","Don't clip it","Don't clip","Do not clip","Do not clip that","Do not clip it","Cancel clip","Never clip that","Don't save a clip","Don't screenshot this","Do not screenshot that","Don't screenshot that"]
TALK="Push A, I'm going B|He's behind you, watch out|I'm reloading, cover me|Let's go that way|Oh my god, that was insane|How did he see that?|I have no ammo left|Can you revive me?|They are in the building|What are you doing?|That is so broken|I need shields|One more game and I'm off|Is it on the left or right?|He's low, finish him|I don't know what that is|Wait for the timer|Nice, good job everyone|That's what I said|It's not that bad|Let me check the map|Give it to me|Which one is it?|The lag is crazy|I think it's over there|We should stick together|Look at that|Leave it, let's rotate|Pick up the rifle|I'm almost there|Hit that guy|Take it, take it|That's it, that's the game|Put it back|You have to click the button|Skip the cutscene|Keep the armor|He's camping at the cliff|I can't hear you|Turn your mic up|Are you serious right now?|Watch the top window|Get out of there|This game is so good|Try it again|Where is he?|Ship it to my house|Quick, get in the car|Look at this|Do that again|It's a trick|Stop it|Throw it|I'll get it|Hold that|Use that|Got him".split('|')
K='dl/x_kok/kokoro-int8-multi-lang-v1_0'
D={'us':('dl/x_tts/vits-piper-en_US-libritts_r-medium-int8','en_US-libritts_r-medium.onnx',0,760),'gb':('dl/x_vctk/vits-piper-en_GB-vctk-medium-int8','en_GB-vctk-medium.onnx',0,85),'kok':(K,'model.int8.onnx',0,53)}
def make(k,ns,nw,ls):
    d,m,_,_=D[k]
    if k=='kok': mc=so.OfflineTtsModelConfig(kokoro=so.OfflineTtsKokoroModelConfig(model=f'{d}/{m}',voices=f'{d}/voices.bin',tokens=f'{d}/tokens.txt',data_dir=f'{d}/espeak-ng-data',lexicon=f'{d}/lexicon-us-en.txt,{d}/lexicon-zh.txt'),num_threads=1)
    else: mc=so.OfflineTtsModelConfig(vits=so.OfflineTtsVitsModelConfig(model=f'{d}/{m}',tokens=f'{d}/tokens.txt',data_dir=f'{d}/espeak-ng-data',noise_scale=ns,noise_scale_w=nw),num_threads=1)
    return so.OfflineTts(so.OfflineTtsConfig(model=mc))
def say(t,k,text,sid,sp):
    g=t.generate(text,sid=sid,speed=sp);x=np.array(g.samples,np.float32);sr=g.sample_rate
    y=np.interp(np.arange(0,len(x),sr/16000),np.arange(len(x)),np.convolve(x,[.25,.5,.25],'same')).astype(np.float32)
    e=np.convolve(np.abs(y),np.ones(320)/320,'same');on=np.where(e>max(e.max()*.04,1e-4))[0]
    return y[max(0,on[0]-160):on[-1]+320] if len(on) else y
def work(a):
    k,seed,secs=a;rng=random.Random(seed);nr=np.random.default_rng(seed);t0=time.time();out=[]
    lo,hi=D[k][2],D[k][3];t=make(k,rng.choice([.5,.667,.9]),rng.choice([.6,.8,1.1]),1)
    while time.time()-t0<secs:
        r=rng.random()*.86 if rng.random()<.7 else rng.random();sid=rng.randrange(lo,hi);sp=rng.uniform(.8,1.6);cls=1 if r<.32 else 2 if r<.48 else 0
        if cls:
            p=rng.choice(CLIP if cls==1 else SHOT);end=rng.choice(['.','!','','!']);text=rng.choice(PRE)+p+end
            x=say(t,k,text[0].upper()+text[1:],sid,sp);e=len(x)
            if rng.random()<.3: x=np.concatenate([x,np.zeros(int(rng.uniform(0,.2)*16000),np.float32),say(t,k,rng.choice(SUF),sid,sp)])
        else:
            q=rng.random();text=rng.choice(NEAR if q<.45 else NEARS if q<.57 else NOT if q<.8 else TALK)
            if rng.random()<.35 and q<.8: text=rng.choice(PRE)+text[0].lower()+text[1:]
            if rng.random()<.25: text+='. '+rng.choice(SUF+TALK)
            x=say(t,k,text,sid,sp);e=len(x)
        out.append(((np.clip(x/max(1e-4,np.abs(x).max()),-1,1)*32000).astype(np.int16),cls,e,f'{k}{sid}',text))
    np.save(f'raw/{k}_{seed}.npy',np.array(out,dtype=object),allow_pickle=True);return k,len(out)
if __name__=='__main__':
    os.makedirs('raw',exist_ok=True);secs=float(sys.argv[1]);b=int(sys.argv[2])
    jobs=[(k,b+i) for i,k in enumerate(['us']*5+['gb']*2+['kok']*1)]
    with Pool(8) as p: print(p.map(work,[(k,s,secs) for k,s in jobs]))
