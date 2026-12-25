# Shared front end: 2.0 s of audio ending at the decision point -> frozen encoder output.
import pathlib,numpy as np,onnxruntime as ort,kaldi_native_fbank as knf
M=str(pathlib.Path(__file__).resolve().parents[2]/'models/kws/encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx')
so=ort.SessionOptions();so.intra_op_num_threads=1;so.inter_op_num_threads=1
S=ort.InferenceSession(M,so,providers=['CPUExecutionProvider']);IN=S.get_inputs()
LEAD,LEN,TAIL,CH=4800,32000,6320,8   # total 43120 samples = 269.5 -> 270 frames
o=knf.FbankOptions();o.frame_opts.dither=0;o.frame_opts.samp_freq=16000;o.frame_opts.snip_edges=False;o.mel_opts.num_bins=80;o.mel_opts.high_freq=-400
Z={i.name:np.zeros([1 if d=='N' else d for d in i.shape],np.int64 if 'int64' in i.type else np.float32) for i in IN if i.name!='x'}
def fbank(x):
    f=knf.OnlineFbank(o);f.accept_waveform(16000,x.tolist());f.input_finished();return np.stack([f.get_frame(i) for i in range(f.num_frames_ready)]).astype(np.float32)
def frame(w):
    w=w[-LEN:];return np.concatenate([np.zeros(LEAD+LEN-len(w),np.float32),w,np.zeros(TAIL,np.float32)])
def enc(w):
    f=fbank(frame(w));st=dict(Z);out=[]
    for c in range(CH):
        r=S.run(None,{'x':f[None,c*32:c*32+45],**st});out.append(r[0][0]);st={k:v for k,v in zip(st,r[1:])}
    return np.concatenate(out).astype(np.float16)
