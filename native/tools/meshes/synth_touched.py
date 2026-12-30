"""synth_touched.py FOLDER [SEED]: made-up draws of df4b2c7798c14c90 that reach every branch, in the form keep_draws.rs writes. NOT the game's data."""
import sys,os,struct
import numpy as np
out=sys.argv[1]; R=np.random.default_rng(int(sys.argv[2]) if len(sys.argv)>2 else 1); os.makedirs(out,exist_ok=True)
items=[]; lines=[]; addr=[0x100000000]
def u(x): return struct.unpack('<I',struct.pack('<f',x))[0]
def item(b): 
    b=bytes(b); b+=b'\0'*(-len(b)%16); n=len(items); open(f'{out}/{n}.bin','wb').write(b); a=addr[0]; addr[0]+=(len(b)+0xfff)&~0xfff; items.append((a,len(b))); lines.append(f' ITEM {n} BYTES {a:#x} {len(b):#x}'); return n,a,len(b)
def tex(dim,w,h,d,comp,data):
    fmt=2; row=w*16; pitch=(row+255)&~255; b=bytearray(pitch*h*d); f=np.asarray(data,np.float32).reshape(d,h,w,4)
    for z in range(d):
        for y in range(h): o=(z*h+y)*pitch; b[o:o+row]=f[z,y].tobytes()
    n=len(items); open(f'{out}/{n}.bin','wb').write(b); items.append(None); lines.append(f' ITEM {n} TEXTURE {dim} {w} {h} {d} 1 {fmt} planes 1')
    vd={2:2,3:4,4:8}[dim]; return n,[fmt,vd,0x1688,0,0,1,0,0,0,0]
def rnd(*s,lo=-1,hi=1): return R.uniform(lo,hi,s).astype(np.float32)
grid=[tex(4,16,16,8,4,rnd(16*16*8,4)*4) for _ in range(6)]; alpha=[tex(4,16,16,8,4,np.concatenate([rnd(2048,3)*4,rnd(2048,1,lo=0)],1)) for _ in range(2)]; turb=tex(4,16,16,8,4,rnd(2048,4,lo=0,hi=1.0)*.98)
flat=lambda n,lo=0,hi=1: tex(3,n,n,1,4,rnd(n*n,4,lo=lo,hi=hi))
globA,globB,gustT,noise,wave,ground=flat(64),flat(64),flat(64),flat(64),flat(64),flat(48)
m=rnd(64*64,4,lo=0); k=R.integers(0,4,64*64); m[k==0]=[1,1,1,0]; m[k==1]=0; m[k==2,3]=0; mask=tex(3,64,64,1,4,m); curve=tex(2,64,1,1,4,rnd(64,4,lo=0)); maps={100+i:flat(32) for i in range(6)}; vols={200+i:flat(32) for i in range(4)}
flatv=lambda a: struct.pack('<%dI'%len(a),*[int(x)&0xffffffff for x in a])
F=lambda *x:[u(float(v)) for v in x]
def wind(flags,vol,gust):
    w=[0]*170
    def p(o,*x):
        for i,v in enumerate(x): w[o//4+i]=u(float(v))
    w[0]=vol; p(92,R.uniform(.2,1.5),R.uniform(0,1.5)); w[35]=flags; p(160,*(rnd(3)*3),.01,.5,1.5); p(184,3.,2.,.013,.7); p(200,-5,4,.017,.8,.9,.6); p(224,2,.3,.6); p(236,-200,200,-3); p(256,30.,1/400,1/400,4.,3.,.7); p(280,R.uniform(.5,2)); w[71]=gust; p(288,.7,1.2)
    s=R.uniform(.02,.05); p(296,-30,-30,-15); p(332,1,1,2); p(348,s*.5); p(372,6.); p(392,-60,-60,-30); p(428,1,1,1.5); p(444,.009); p(488,-25,-30,-15); p(524,1,1.1,2); p(540,s*.5); p(584,-40,-40,-20); p(620,1,1,2); p(636,.0125)
    return w
def lists(t,i):
    for o,k in ((0,i%5),(5,(i//2)%6),(10,(i+2)%5),(15,(i//3)%7)):
        t[o]=[0,1,3,6,9,15,16][k] if k<7 else 0; b=R.integers(0,40,16); 
        for q in range(4): t[o+1+q]=int(b[4*q])|int(b[4*q+1])<<8|int(b[4*q+2])<<16|int(b[4*q+3])<<24
def touches():
    r=[]
    for q in range(40):
        a=R.uniform(0,2*np.pi); l=R.uniform(.5,14)
        r+=F(*(R.uniform(-22,60,2)),R.uniform(-8,30),np.cos(a),np.sin(a),l,R.uniform(1,12),R.uniform(-.4,1.6),*(rnd(2)),0,R.uniform(.5,6),R.uniform(.5,6),R.uniform(1,20))+[int(R.integers(0,16))]
    return flatv(r)
def draw(i):
    pack=[0,0,1,2,3][i%5]; fl=[(0,0),(2,2),(4,4),(2,4),(6,0),(3,2)][i%6]; gn=[(0,0),(3,5),(9,9),(16,2),(1,0)][i%5]; vn=[0,1,2,3][(i//2)%4]
    e={}; prop=int(R.integers(0,8)); patch=int(R.integers(0,4)); typ=int(R.integers(0,3))
    many=1 if pack else int(R.integers(3,7)); metas=int(R.integers(20,40))
    vl=[];pl=[];ds=[]; NV=160
    for q in range(many):
        a=int(R.integers(9,128//(1<<pack)+1)) ; b=int(R.integers(5,128//(1<<pack)+1)); v0=len(vl); p0=len(pl); vl+=list(R.integers(0,NV,a)); pl+=[int(x)|int(y)<<7|int(z)<<14 for x,y,z in R.integers(0,a,(b,3))]
        ds+=[(a-1)|(b-1)<<7|(v0>>16&1)<<14|(p0>>16&1)<<15,(v0&65535)|(p0&65535)<<16,0,0]
    vb=[int(vl[j])|(int(vl[j+1]) if j+1<len(vl) else 0)<<16 for j in range(0,len(vl),2)]
    mesh=flatv([many,len(pl),0]+ds+pl+vb); sh=lambda b,k:b'\0'*(4*k)+b
    def ent(name,b,k=0,size=None):
        n,a,l=item(sh(b,k)); e[name]=f' ENTRY {name} BYTES {n} {a+4*k:#x} {(size or len(b)):#x}'
    ent('1.3',mesh); ent('1.1',flatv([0]*5+[prop]+[0]*2)); pi=[0]*(12*8); pi[prop*12+2]=patch<<16|7; pi[prop*12+6]=typ<<16|9; ent('0.89',flatv(pi),1)
    pa=[]; 
    for q in range(4): pa+=F(*(rnd(3)*20),*rnd(3,lo=10,hi=40),0,.5,1.7,0,0,0,0,0,0,0)
    ent('0.29',flatv(pa)); ntile=[0,1,2,5,3][i%5]; ty=[]
    for q in range(3):
        t=[0]*228; t[31]=int(i%3==0); lists(t,i); t[32]=u(.1);t[33]=u(1.4);t[34]=ntile&0xffffffff
        for j in range(ntile): h=[(100+j%6,103),(0,101+j%5),(102,0),(0,0)][(j+i)%4] if j<ntile-1 else (104,105) if i%4 else (105,0); t[35+4*j:39+4*j]=[0 if j>=ntile-2 else 1,(j+1)%2 if j<ntile-1 else 0,h[0],h[1]]
        ty+=t
    ent('0.60',flatv(ty),i%4); ent('0.43',touches(),(i+1)%4); ent('0.40',touches(),i%3)
    g=[0]*64; g[0]=[0,2,4,8,1,6,10][i%7]; g[32]=u(60.);g[33:37]=F(*(rnd(2)*10),.1,.2); g[37]=u(.35);g[41]=u(20.);g[42]=u([40.,0.][i%4==1]); g[51:55]=F(.5,9.,35.,.8); g[55:59]=F(.3,.05,.2,.9); g[59:62]=F(.4,.6,.5); ent('0.79',flatv(g))
    meta=[int(R.integers(0,64))|int(R.integers(0,256))<<16 for _ in range(metas*8+64)]; ent('1.6',flatv(meta)); ent('1.5',flatv([u(x) for x in rnd(256*2)*.3])); ent('1.2',flatv(R.integers(0,2**32,64*4)))
    rot=[]
    for q in range(72): c,s=np.cos(q*np.pi/36),np.sin(q*np.pi/36); rot+=F(c,s,0,0,-s,c,0,0,0,0,1,0)
    ent('0.8',flatv(rot),3); ent('0.55',flatv([0]*386+F(*R.uniform(0,500,2))+[0]*2)); ent('0.86',flatv([(int(R.integers(1,1<<pack))+ (5<<pack))<<15 if pack else 0]*64))
    ent('1.4',flatv([0]*17+F(.7,.8)+[0]*5)); W=F(1,0,0,0, 0,1,0,0, 0,0,1,0, 3,4,5,1); W2=F(1,.01,0,0, -.01,1,0,0, 0,0,1,0, 3.1,4,5,1); ent('1.7',flatv(W+W2)); cam=[0]*120; cam[0:16]=F(1,0,0,0, 0,0,1,0, 0,1,0,0, 0,0,60,1); 
    for o in (88,104): cam[o:o+16]=F(1.,0,0,0, 0,0,.0,1, 0,1.7,0,0, 0,0,.1,60+(o==104)*.2)
    ent('1.10',flatv(cam)); K=[0]*64; K[16]=u([.8,0.,1.,-.5][i%4]); K[17]=u([1.,1.,0.][i%3]); K[20:24]=F(.3,6,2.2,1.3); K[24:28]=F(-3,9,2,14); K[28:31]=F(1,6,.8); K[48]=u([0.,0.,1.][(i//3)%3]); K[49]=u([.3,0.,.95][i%3]); K[63]=u([0.,1.][(i//2)%2]); K[31]=int(i%6!=5); K[32:36]=F(.4,7,3.1,1.7); K[36:40]=F(.6,.4,.9,.3); K[40:44]=F(.9,.5,.6,.7); ent('2.0',flatv(K))
    ent('0.28',flatv(wind(fl[0],vn,gn[0])+wind(fl[1],vn,gn[1])),i%4)
    def gusts():
        r=[]
        for q in range(20): r+=F(*(rnd(3)*10),*rnd(3),*(rnd(3)*2),*rnd(3),0,R.uniform(.01,.1),R.uniform(0,2))
        return flatv(r)
    ent('0.32',gusts(),(i+1)%4); ent('0.62',gusts(),(i+2)%4); vv=[]
    for q in range(8): vv+=F(-60,60,-30,0,0,0,1/120,1/120,0,1.1,.9,.8,20.,.1,-5.,.2,0,0,0,0,1,1,1,0,-1,-1,-1,0,2,2,2,0,R.uniform(.3,1),0.)+[q%3,200+q%4]
    ent('0.83',flatv(vv),i%3)
    T={'0.97':grid[0],'0.108':turb,'0.120':noise,'0.123':grid[1],'0.125':alpha[0],'0.127':wave,'0.135':grid[2],'0.147':ground,'0.153':globA,'0.155':grid[3],'0.166':grid[4],'0.176':grid[5],'0.181':gustT,'0.183':globB,'0.184':alpha[1],'1.8':mask,'1.9':curve}
    D=lambda st,off,fmt:(st//4)<<5|(off//4)<<9|fmt; v=[0]*32; f6=i%2==0; f2=i%3==1; off=[128]
    for st in (8,4,4 if f6 else 16,4,8 if f2 else 4): off.append(off[-1]+st*NV)
    v[0]=D(8,off[0],0);v[2]=D(4,off[1],0);v[1]=D(4 if f6 else 16,off[2],6 if f6 else 1);v[12]=D(4,off[3],0);v[3]=D(8 if f2 else 4,off[4],2 if f2 else 3)
    v[24:28]=(F(-.1,-.3,-.3) if i%3!=2 else F(-.3,-.3,-.1))+[i%3]; v[28:32]=F(.6/2**24,.6/2**24,(1.8 if i%3==2 else .6)/65536,1.5)
    n=R.integers(0,2**32,NV); n=n&0x7fffffff if i%3==0 else n
    v+=list(R.integers(0,2**32,2*NV)); v+=list(n); v+=list(R.integers(0,2**32,NV)) if f6 else [u(x) for x in rnd(4*NV,lo=0)]; v+=list(R.integers(0,2**32,NV)); v+=[u(x) for x in rnd(2*NV)] if f2 else list(R.integers(0,2**32,NV))
    rn,ra,rl=item(flatv(v)); groups=int(R.integers(4,12)) if pack else many*8
    lines.append(f'DRAW df4b2c7798c14c90 list 1 call {i} Groups {{ count: {groups} }} viewport [] | made up'); lines.append(f' WORD 13 {pack<<29|(1<<27 if pack else 0)|3:08x}')
    lines.extend([' TABLE 8 0',' TABLE 9 1',' TABLE 10 2',f' ROOT 3 BYTES {rn} {ra:#x} {rl:#x}']); lines.extend(e.values()); lines.extend(f' ENTRY {k} TEXTURE {n} '+' '.join(map(str,w)) for k,(n,w) in T.items())
for n,(k,w) in {**maps,**vols}.items(): lines.append(f' NUMBER {n} TEXTURE {k} '+' '.join(map(str,w)))
for i in range(60): draw(i)
open(out+'/kept.txt','w').write('\n'.join(lines)+'\n'); print(len(items),'things')
