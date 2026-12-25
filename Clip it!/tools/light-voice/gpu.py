import torch,sys,time,numpy as np,glob,kaldi_native_fbank as knf
sys.path.insert(0,'ortgpu');import onnxruntime as ort
class Enc:
    """Unquantised copy of the app's encoder on the graphics card, for batches of windows."""
    def __init__(s,B=256):
        so=ort.SessionOptions();so.log_severity_level=3;s.S=ort.InferenceSession(glob.glob('dl/x_kws/*/encoder-epoch-12-avg-2-chunk-16-left-64.onnx')[0],so,providers=[('CUDAExecutionProvider',{'arena_extend_strategy':'kSameAsRequested','gpu_mem_limit':3000*2**20,'cudnn_conv_algo_search':'HEURISTIC'}),'CPUExecutionProvider']);s.IN=[i for i in s.S.get_inputs()];s.ON=[o.name for o in s.S.get_outputs()];s.B=B
        s.win=torch.hann_window(400,periodic=False,device='cuda')**.85
        o=knf.FbankOptions();o.frame_opts.samp_freq=16000;o.mel_opts.num_bins=80;o.mel_opts.high_freq=-400
        m=lambda f:1127*np.log(1+f/700);lo,hi=m(20),m(7600);d=(hi-lo)/81;fb=np.zeros((80,257),np.float32);mel=m(np.arange(257)*31.25)
        for b in range(80):
            l,c,r=lo+b*d,lo+(b+1)*d,lo+(b+2)*d;u=(mel-l)/d;v=(r-mel)/d;fb[b]=np.maximum(0,np.minimum(u,v))
        fb[:,256]=0;s.fb=torch.tensor(fb,device='cuda').T
    def fbank(s,x):
        n=(x.shape[1]+80)//160;p=120;idx=(torch.arange(n,device='cuda')[:,None]*160+80-200+torch.arange(400,device='cuda')[None]);N=x.shape[1];idx=torch.where(idx<0,-idx-1,idx);idx=torch.where(idx>=N,2*N-1-idx,idx)
        
        return torch.cat([s.fb1(x[:,i]) for i in idx.split(400)],1)
    def fb1(s,f):
        f=f-f.mean(2,keepdim=True);f=f-.97*torch.cat([f[...,:1],f[...,:-1]],2);P=torch.fft.rfft(f*s.win,512).abs()**2;return torch.log(torch.clamp(P@s.fb,min=1.1920929e-07))
    def __call__(s,x,ch):
        f=s.fbank(x).contiguous();B=len(x);out=[];st={}
        for i in s.IN:
            if i.name!='x': st[i.name]=torch.zeros([B if d=='N' else d for d in i.shape],dtype=torch.int64 if 'int64' in i.type else torch.float32,device='cuda')
        for c in range(ch):
            b=s.S.io_binding();v={'x':f[:,c*32:c*32+45].contiguous(),**st}
            for k,t in v.items(): b.bind_input(k,'cuda',0,np.int64 if t.dtype==torch.int64 else np.float32,tuple(t.shape),t.data_ptr())
            r={}
            for j,o in enumerate(s.ON):
                t=torch.empty((B,8,320),device='cuda') if j==0 else torch.empty_like(list(st.values())[j-1]);r[o]=t;b.bind_output(o,'cuda',0,np.int64 if t.dtype==torch.int64 else np.float32,tuple(t.shape),t.data_ptr())
            torch.cuda.synchronize();s.S.run_with_iobinding(b);out.append(r[s.ON[0]]);st={k:r[o] for k,o in zip(st,s.ON[1:])}
        return torch.cat(out,1)
