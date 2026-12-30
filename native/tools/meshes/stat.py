"""stat.py KEPT HASH: how many turns the loops take."""
import sys,struct,collections
d,h=sys.argv[1:3]; items={}; draws=[]; cur=None
for l in open(d+'/kept.txt',encoding='utf8'):
    w=l.split()
    if w[0]=='DRAW': cur={'h':w[1],'w':{},'e':{},'l':l.strip(),'n':1,'lost':[]}; draws.append(cur)
    elif w[0]=='ITEM' and w[2]=='BYTES': items[int(w[1])]=(int(w[3],16),int(w[4],16))
    elif w[0]=='WORD': cur['w'][int(w[1])]=int(w[2],16)
    elif w[0]=='GROUPS': cur['g']=(int(w[2]),int(w[3],16))
    elif w[0]=='LOST': cur['lost'].append(l.strip())
    elif w[0]=='ENTRY':
        k=3 if w[2]=='short' else 2
        cur['e'][w[1]]=(int(w[k+1]),int(w[k+2],16) if w[k]=='BYTES' else None,int(w[k+3],16) if w[k]=='BYTES' else 0)
cache={}
def rd(n,a,c=1,f='I'):
    if n not in cache: cache[n]=open(f'{d}/{n}.bin','rb').read()
    o=a-items[n][0]; return struct.unpack_from('<%d%s'%(c,f),cache[n],o)
c=collections.Counter(); groups=0; mine=[x for x in draws if x['h']==h]; print(len(mine),'draws'); 
for x in mine:
    if 'g' in x: g=rd(*x['g'])[0]
    else: g=int(x['l'].split('count: ')[1].split()[0])
    groups+=g; n,a,_=x['e']['0.28']; f=rd(n,a+140)[0]; f1=rd(n,a+820)[0]
    c['volumes now %d then %d, gusts now %d then %d, flags %x %x'%(rd(n,a)[0],rd(n,a+680)[0],rd(n,a+284)[0],rd(n,a+964)[0],f,f1)]+=g
    c['pack %d'%(x['w'].get(13,0)>>29)]+=g
    n,a,_=x['e']['1.1']; p=rd(n,a+20)[0]; n,a,_=x['e']['0.89']; t=rd(n,a+p*48+24)[0]>>16; n,a,l=x['e']['0.60']
    c['tiles %d'%rd(n,a+t*912+136,1,'i')[0]]+=g
    if '2.0' in x['e']: n,a,_=x['e']['2.0']; c['wind on %d'%rd(n,a+124)[0]]+=g
    n,a,_=x['e']['0.79']; c['globals %x'%rd(n,a)[0]]+=g
print(groups,'groups')
for k,v in sorted(c.items()): print('%8d  %s'%(v,k))
print(collections.Counter(' '.join(s.split()[:2]) for x in mine for s in x['lost']).most_common(12))
