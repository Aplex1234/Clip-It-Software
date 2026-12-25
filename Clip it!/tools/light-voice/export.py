# App's small encoder + trained listener -> one streaming model the app's voice library runs by itself.
import pathlib,onnx,numpy as np,torch,sys
from onnx import helper as H,numpy_helper as N,TensorProto as T
from snet import SNet
M=str(pathlib.Path(__file__).resolve().parents[2]/'models/kws/encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx')
W=['▁clip_that','▁clip_it','▁save_a_clip','▁screenshot_this','▁screenshot_that','▁cancel_clip']
def export(paths,th,out,tok='tokens.txt'):
    m=onnx.load(M);g=m.graph;vi=H.make_tensor_value_info;c=lambda n,a:g.initializer.append(N.from_array(np.asarray(a),n));A=lambda op,i,o,**k:g.node.append(H.make_node(op,i,[o],**k))
    nets=[]
    for p in paths: s=torch.load(p,map_location='cpu');nets.append({a:b.float().numpy() for a,b in s.items()})
    h=nets[0]['p.bias'].shape[0];tot=h*len(nets) # members of the ensemble share one state slot
    inp=list(g.input);outp=list(g.output);nl=6;at=1+6*nl
    ex=[('cached_key_6',[1,'N',1]),('cached_nonlin_attn_6',[1,'N',1,tot*3//4]),('cached_val1_6',[1,'N',1]),('cached_val2_6',[1,'N',1]),('cached_conv1_6',['N',tot,16]),('cached_conv2_6',['N',tot,16])]
    ni=inp[:at]+[vi(n,T.FLOAT,s) for n,s in ex]+inp[at:];no=[vi('log_probs',T.FLOAT,['N',8,7])]+outp[1:at]+[vi('new_'+n,T.FLOAT,s) for n,s in ex]+outp[at:]
    del g.input[:];g.input.extend(ni);del g.output[:];g.output.extend(no)
    for n,_ in ex[:4]: A('Identity',[n],'new_'+n)
    e=outp[0].name;pr=[];c1=[];c2=[];c('ax1',np.array([1],np.int64));c('ax2',np.array([2],np.int64));c('m16',np.array([-16],np.int64));c('big',np.array([2**40],np.int64));c('eps',np.float32(1e-5))
    for k,P in enumerate(nets):
        q=f'n{k}_'
        for a,b in(('lw',P['n.weight']),('lb',P['n.bias']),('pw',P['p.weight'].T.copy()),('pb',P['p.bias']),('ow',P['o.weight'].T.copy()),('ob',P['o.bias']),('w1',P['c1.weight']),('b1',P['c1.bias']),('w2',P['c2.weight']),('b2',P['c2.bias'])): c(q+a,b)
        c(q+'s0',np.array([k*h],np.int64));c(q+'s1',np.array([(k+1)*h],np.int64))
        B=lambda op,i,o,**kw:A(op,i,q+o,**kw)
        B('ReduceMean',[e],'m',axes=[2],keepdims=1);B('Sub',[e,q+'m'],'d');B('Mul',[q+'d',q+'d'],'d2');B('ReduceMean',[q+'d2'],'v',axes=[2],keepdims=1);B('Add',[q+'v','eps'],'ve');B('Sqrt',[q+'ve'],'s');B('Div',[q+'d',q+'s'],'nz');B('Mul',[q+'nz',q+'lw'],'nn');B('Add',[q+'nn',q+'lb'],'no')
        B('MatMul',[q+'no',q+'pw'],'p1');B('Add',[q+'p1',q+'pb'],'p2');B('Relu',[q+'p2'],'p3');B('Transpose',[q+'p3'],'h0',perm=[0,2,1])
        for j in(1,2):
            B('Slice',[f'cached_conv{j}_6',q+'s0',q+'s1','ax1'],f'c{j}');B('Concat',[q+f'c{j}',q+f'h{j-1}'],f'x{j}',axis=2);B('Slice',[q+f'x{j}','m16','big','ax2'],f'nc{j}');B('Conv',[q+f'x{j}',q+f'w{j}',q+f'b{j}'],f'k{j}');B('Relu',[q+f'k{j}'],f'r{j}');B('Add',[q+f'h{j-1}',q+f'r{j}'],f'h{j}')
        B('Transpose',[q+'h2'],'t',perm=[0,2,1]);B('MatMul',[q+'t',q+'ow'],'o1');B('Add',[q+'o1',q+'ob'],'o2');B('Softmax',[q+'o2'],'pr',axis=2);pr.append(q+'pr');c1.append(q+'nc1');c2.append(q+'nc2')
    A('Concat',c1,'new_cached_conv1_6',axis=1);A('Concat',c2,'new_cached_conv2_6',axis=1)
    A('Sum',pr,'ps');c('kk',np.float32(1/len(nets)));A('Mul',['ps','kk'],'p')
    # Greedy pick: a kind's total goes to its likeliest phrase, and must beat the threshold.
    th=th if isinstance(th,(list,tuple)) else [th]*3;parts=[]
    for i,(a,b) in enumerate(((1,4),(4,6),(6,7))):
        c(f'a{i}',np.array([a],np.int64));c(f'b{i}',np.array([b],np.int64));A('Slice',['p',f'a{i}',f'b{i}','ax2'],f'g{i}');A('ReduceSum',[f'g{i}','ax2'],f't{i}',keepdims=1);A('ReduceMax',[f'g{i}'],f'x{i}_',axes=[2],keepdims=1);A('GreaterOrEqual',[f'g{i}',f'x{i}_'],f'q{i}');A('Cast',[f'q{i}'],f'f{i}',to=T.FLOAT);c(f'th{i}',np.float32(1/th[i]));A('Mul',[f't{i}',f'th{i}'],f'u{i}');A('Mul',[f'u{i}',f'f{i}'],f'z{i}');parts.append(f'z{i}')
    c('zero',np.float32(0));A('Mul',['t0','zero'],'t00');c('one',np.float32(1));A('Add',['t00','one'],'z_')
    A('Concat',['z_']+parts,'cat',axis=2);c('sm',np.float32(1e-6));A('Add',['cat','sm'],'cat2');A('Log',['cat2'],'log_probs')
    md={p.key:p.value for p in m.metadata_props};md['comment']='clip it light voice'
    for k,v in(('num_encoder_layers',1),('encoder_dims',tot),('cnn_module_kernels',33),('left_context_len',1),('query_head_dims',1),('value_head_dims',1),('num_heads',1)): md[k]+=f',{v}'
    del m.metadata_props[:];H.set_model_props(m,md);onnx.checker.check_model(m);onnx.save(m,out)
    open(tok,'w',encoding='utf-8',newline='\n').write('<blk> 0\n'+''.join(f'{w} {i+1}\n' for i,w in enumerate(W)))
if __name__=='__main__':
    # python export.py r11.pt,r12.pt,r13.pt 0.5
    export(sys.argv[1].split(','),float(sys.argv[2]),'clip-listener.onnx','clip-listener.txt')
