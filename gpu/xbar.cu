// XBAR load: GPU code only.
// Reads are checked in flight. Writes go to a second region and are read back by the thread that wrote them. Each time a
// thread comes back to a place it writes the data of another block there (KEY), so a write that never lands is found too.
// The data is in 512-byte chunks of 32 blocks. Each block is 16 bytes: three hashed words and a check word.
#include <cstdint>
#define LOGN 65536
#define KEY 0x9E3779B9u // odd, so that every pass over the written buffer, in every launch, gives a place another key
struct Err{uint32_t sm,kind,blk; uint32_t got[4],again[4],exp[4];};   // kind 0 = read, 1 = write read back
struct Out{uint64_t rd,wr,fma,errs,clk,ns; uint32_t sm,pad;};         // one per kernel block: bytes read and written, errors, time
__device__ __forceinline__ uint64_t gtime(){uint64_t t; asm volatile("mov.u64 %0, %%globaltimer;":"=l"(t)); return t;}
__device__ __forceinline__ uint32_t smid(){uint32_t t; asm volatile("mov.u32 %0, %%smid;":"=r"(t)); return t;}
__device__ __forceinline__ void nap(uint32_t ns){asm volatile("nanosleep.u32 %0;"::"r"(ns));}
__device__ __forceinline__ uint32_t H(uint32_t i){i*=2654435761u; i^=i>>15; i*=0x85ebca6bu; return i^(i>>13);}
__device__ __forceinline__ uint4 block(uint32_t b){ uint4 v; v.x=H(b*3+1);v.y=H(b*3+2);v.z=H(b*3+3);v.w=v.x^v.y^v.z^b; return v; }
__device__ __forceinline__ uint4 ldcg4(const uint4*p){uint4 v; asm volatile("ld.global.cg.v4.u32 {%0,%1,%2,%3},[%4];":"=r"(v.x),"=r"(v.y),"=r"(v.z),"=r"(v.w):"l"(p)); return v;}
__device__ __forceinline__ uint32_t chk(uint4 v){return v.x^v.y^v.z^v.w;}
extern "C" __global__ void fill(uint4*b,uint32_t n){uint32_t i=blockIdx.x*blockDim.x+threadIdx.x;for(;i<n;i+=gridDim.x*blockDim.x)b[i]=block(i);}
__device__ __noinline__ void report(Err*log,uint32_t*nlog,uint32_t kind,uint32_t b,uint4 v,uint4 x,const uint4*buf){ uint32_t k=atomicAdd(nlog,1); if(k<LOGN){uint4 a=ldcg4(buf+b);Err&e=log[k];e.sm=smid();e.kind=kind;e.blk=b;
  e.got[0]=v.x;e.got[1]=v.y;e.got[2]=v.z;e.got[3]=v.w;e.again[0]=a.x;e.again[1]=a.y;e.again[2]=a.z;e.again[3]=a.w;e.exp[0]=x.x;e.exp[1]=x.y;e.exp[2]=x.z;e.exp[3]=x.w;} }
// Launch with one 1024-thread block per SM. nch = chunks in the read buffer (a power of two), wch = chunks in the write buffer,
// ns = how long to run, on/off = optional pulsing in ns (off = 0 for a steady load), fq = extra maths per read, wn = write every wn-th step.
extern "C" __global__ void hunt(const uint4*buf,uint32_t nch,uint4*wb,uint32_t wch,uint64_t ns,uint64_t on,uint64_t off,int fq,int wn,Out*out,Err*log,uint32_t*nlog,uint32_t epoch,uint32_t nsm){
  const int t=threadIdx.x,lane=t&31; const uint32_t sm=smid(),me=sm*32+(t>>5),owners=nsm*32,slots=wch/owners,m=nch-1; uint64_t t0=gtime(),c0=clock64(),end=t0+ns,rd=0,wr=0,fm=0;
  uint32_t it=0,errs=0,wi=0,seed=H(me+epoch*7919); float a=.1f+t*1e-4f,b=a+.2f,c=a+.3f,d=a+.4f; uint32_t lastw=0,lastk=0,key=(epoch<<16)*KEY; bool havew=false;
  while(true){ uint64_t now=gtime(); if(now>=end)break; if(off&&now%(on+off)>=on){nap(200);continue;}
    for(int i=0;i<16;i++){ uint32_t q[4]; uint4 v[4];
      #pragma unroll
      for(int k=0;k<4;k++){q[k]=((seed+it*40503u)&m)*32+lane;it++;}
      #pragma unroll
      for(int k=0;k<4;k++)v[k]=ldcg4(buf+q[k]);
      for(int f=0;f<fq;f++){
        #pragma unroll
        for(int u=0;u<4;u++){a=fmaf(-a,a,1.9f);b=fmaf(-b,b,1.9f);c=fmaf(-c,c,1.9f);d=fmaf(-d,d,1.9f);} }
      uint32_t acc=0;
      #pragma unroll
      for(int k=0;k<4;k++)acc|=chk(v[k])^q[k];
      if(acc)for(int k=0;k<4;k++)if(chk(v[k])^q[k]){report(log,nlog,0,q[k],v[k],block(q[k]),buf);errs++;}
      if(wn&&(i%wn)==0){ if(havew){uint4 r=ldcg4(wb+lastw),x=block(lastk);if((r.x^x.x)|(r.y^x.y)|(r.z^x.z)|(r.w^x.w)){report(log,nlog,1,lastw,r,x,wb);errs++;} rd+=16;}
        lastw=(me+wi*owners)*32+lane; lastk=lastw+key; if(++wi>=slots){wi=0;key+=KEY;} wb[lastw]=block(lastk); havew=true; wr+=16; } }
    rd+=16*64; fm+=16*fq*16; }
  uint64_t c1=clock64(),t1=gtime(); if(a==7.f&&b==7.f&&c==7.f&&d==7.f)errs+=1000000; // never so: it keeps the compiler from leaving the extra maths out
  Out*o=out+blockIdx.x; atomicAdd((unsigned long long*)&o->rd,(unsigned long long)rd);atomicAdd((unsigned long long*)&o->wr,(unsigned long long)wr);atomicAdd((unsigned long long*)&o->fma,(unsigned long long)fm);atomicAdd((unsigned long long*)&o->errs,(unsigned long long)errs);
  if(t==0){o->clk=c1-c0;o->ns=t1-t0;o->sm=sm;} }
