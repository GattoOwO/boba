// asm.exe IN.ll OUT.dxil: a program from its text, checked and signed.
#include <windows.h>
#include <wrl/client.h>
using Microsoft::WRL::ComPtr;
#include <dxcapi.h>
#include <cstdio>
#include <vector>
#include <fstream>
#include <iterator>
#include <string>
int main(int n, char** a) {
  std::string bin = "C:\\Program Files (x86)\\Windows Kits\\10\\bin\\10.0.26100.0\\x64\\";
  HMODULE d = LoadLibraryA((bin + "dxil.dll").c_str()), c = LoadLibraryA((bin + "dxcompiler.dll").c_str());
  auto mk = (DxcCreateInstanceProc)GetProcAddress(d, "DxcCreateInstance"), mc = (DxcCreateInstanceProc)GetProcAddress(c, "DxcCreateInstance");
  ComPtr<IDxcValidator> v; ComPtr<IDxcUtils> u; ComPtr<IDxcAssembler> as;
  if (FAILED(mk(CLSID_DxcValidator, IID_PPV_ARGS(&v))) || FAILED(mc(CLSID_DxcUtils, IID_PPV_ARGS(&u))) || FAILED(mc(CLSID_DxcAssembler, IID_PPV_ARGS(&as)))) { puts("no tools"); return 1; }
  std::ifstream f(a[1], std::ios::binary); std::vector<char> b((std::istreambuf_iterator<char>(f)), {});
  auto text = [](IDxcOperationResult* r) { ComPtr<IDxcBlobEncoding> m; if (r) r->GetErrorBuffer(&m); return std::string(m ? (char*)m->GetBufferPointer() : "", m ? m->GetBufferSize() : 0); };
  ComPtr<IDxcBlobEncoding> e; u->CreateBlob(b.data(), (UINT32)b.size(), CP_UTF8, &e); ComPtr<IDxcOperationResult> r; HRESULT h = as->AssembleToContainer(e.Get(), &r), s = E_FAIL; if (SUCCEEDED(h)) r->GetStatus(&s);
  if (FAILED(h) || FAILED(s)) { printf("%s not assembled: %08x %08x %.2000s\n", a[1], (unsigned)h, (unsigned)s, text(r.Get()).c_str()); return 1; }
  ComPtr<IDxcBlob> o; r->GetResult(&o);
  ComPtr<IDxcOperationResult> q; h = v->Validate(o.Get(), DxcValidatorFlags_InPlaceEdit, &q); s = E_FAIL; if (SUCCEEDED(h)) q->GetStatus(&s);
  if (FAILED(s)) { printf("%s not valid: %08x %.3000s\n", a[1], (unsigned)s, text(q.Get()).c_str()); return 1; }
  ComPtr<IDxcBlob> o2; q->GetResult(&o2); if (o2 && o2->GetBufferSize()) o = o2;
  std::ofstream(a[2], std::ios::binary).write((char*)o->GetBufferPointer(), o->GetBufferSize()); printf("%s %zu bytes\n", a[2], (size_t)o->GetBufferSize()); }
