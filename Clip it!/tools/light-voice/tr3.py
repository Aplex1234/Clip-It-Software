import sys,glob
from strain import run
g=lambda d:[p[:-4] for p in sorted(glob.glob(d+'*.pkl'))]
if __name__=='__main__':
    P,out,seed,h=int(sys.argv[1]),sys.argv[2],int(sys.argv[3]),int(sys.argv[4]);H=g('shh/');ex=g('shn/')*4+H*max(1,round(900/len(H)));print(len(g('sh/'))*P,len(ex));run(g('sh/'),P,out,h=h,seed=seed,ex=ex)
