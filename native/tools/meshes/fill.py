"""fill.py KEPT: writes KEPT/kept.txt anew from KEPT/kept-as-it-came.txt, with a small list in place of entry 0.86 (235 MB, not kept): for each packed draw the
number of pieces, MADE UP as groups << pack (every group full). The low 27 bits of word 13 name the place in the list."""
import sys,os,struct,shutil
k=sys.argv[1]; src=k+'/kept-as-it-came.txt'
if not os.path.exists(src): shutil.copy(k+'/kept.txt',src)
L=open(src).read().splitlines(); items={}
for l in L:
    p=l.split()
    if p and p[0]=='ITEM' and p[2]=='BYTES': items[int(p[1])]=(int(p[3],16),int(p[4],16))
n=max(int(l.split()[1]) for l in L if l.startswith(' ITEM'))+1; A=0x7f0000000000; out=[]; words=[]; cur=None
draws=[]; 
for i,l in enumerate(L):
    if l.startswith('DRAW'): draws.append(i)
draws.append(len(L)); packed=0
for a,b in zip(draws,draws[1:]):
    B=L[a:b]; w=0; g=0
    for l in B:
        p=l.split()
        if l.startswith(' WORD 13 '): w=int(p[2],16)
        if l.startswith(' GROUPS BYTES'): it=int(p[2]); at=int(p[3],16); g=struct.unpack('<I',open(f'{k}/{it}.bin','rb').read()[at-items[it][0]:][:4])[0]
        if 'Groups { count:' in l: g=int(l.split('count:')[1].split()[0])
    if w>>29:
        packed+=1; me=len(words); words.append((g<<(w>>29))<<15&0xffffffff)
        B=[f' WORD 13 {(w&~0x7ffffff)|me:08x}' if l.startswith(' WORD 13 ') else l for l in B]
    out+=[f' ENTRY 0.86 BYTES {n} {A:#x} 0x10000' if l.startswith(' LOST ENTRY 0.86') else l for l in B]
b=struct.pack('<%dI'%len(words),*words).ljust(0x10000,b'\0'); open(f'{k}/{n}.bin','wb').write(b)
out=L[:draws[0]]+[f' ITEM {n} BYTES {A:#x} 0x10000']+out; open(k+'/kept.txt','w').write('\n'.join(out)+'\n'); print(packed,'packed draws of all programs, item',n)
