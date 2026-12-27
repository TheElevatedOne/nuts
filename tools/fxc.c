// fxc.exe COMPILER.dll IN.hlsl PROFILE OUT.dxbc: compiles a Direct3D 11 shader with Microsoft's compiler, d3dcompiler_47.dll.
// Its shaders are the ones that Windows surely takes. tools/shaders.sh runs this with Wine.
#include <stdio.h>
#include <stdlib.h>
#include <windows.h>

typedef struct Blob Blob;
struct Blob {
    struct {
        HRESULT (WINAPI *QueryInterface)(Blob *, const void *, void **);
        ULONG (WINAPI *AddRef)(Blob *);
        ULONG (WINAPI *Release)(Blob *);
        void *(WINAPI *GetBufferPointer)(Blob *);
        SIZE_T (WINAPI *GetBufferSize)(Blob *);
    } *methods;
};
typedef HRESULT (WINAPI *Compile)(const void *, SIZE_T, const char *, const void *, void *, const char *, const char *, UINT, UINT, Blob **, Blob **);

int main(int count, char **arguments)
{
    if (count != 5) {
        fprintf(stderr, "fxc COMPILER.dll IN.hlsl PROFILE OUT.dxbc\n");
        return 2;
    }
    HMODULE library = LoadLibraryA(arguments[1]);
    Compile compile = library ? (Compile)(void *)GetProcAddress(library, "D3DCompile") : NULL;
    if (!compile) {
        fprintf(stderr, "%s has no D3DCompile\n", arguments[1]);
        return 1;
    }
    FILE *in = fopen(arguments[2], "rb");
    if (!in) {
        perror(arguments[2]);
        return 1;
    }
    static char source[1 << 20];
    size_t size = fread(source, 1, sizeof source, in);
    fclose(in);
    Blob *code = NULL, *messages = NULL;
    // D3DCOMPILE_OPTIMIZATION_LEVEL3 | D3DCOMPILE_WARNINGS_ARE_ERRORS
    HRESULT result = compile(source, size, arguments[2], NULL, NULL, "main", arguments[3], 1 << 15 | 1 << 18, 0, &code, &messages);
    if (messages)
        fprintf(stderr, "%.*s", (int)messages->methods->GetBufferSize(messages), (char *)messages->methods->GetBufferPointer(messages));
    if (FAILED(result) || !code)
        return 1;
    FILE *out = fopen(arguments[4], "wb");
    if (!out || fwrite(code->methods->GetBufferPointer(code), 1, code->methods->GetBufferSize(code), out) != code->methods->GetBufferSize(code)) {
        perror(arguments[4]);
        return 1;
    }
    return fclose(out) ? 1 : 0;
}
