// Decodes the lines of `freemix-omt-probe streams` with libvmx and compares
// the hash of each whole picture with the one FreeMix's decoder came to.
#include <algorithm>
#include <cstdlib>
#include <iostream>
#include <string>
#include <vector>
#include "vmxcodec.h"

int main() {
    std::string first;
    int same = 0, wrong = 0;
    while (std::cin >> first) {
        if (first == "none") { std::string rest; std::getline(std::cin, rest); std::cout << "  not carried:" << rest << "\n"; continue; }
        int w = std::stoi(first), h, deep, fields;
        unsigned long long want;
        std::string hex;
        std::cin >> h >> deep >> fields >> want >> hex;
        std::vector<BYTE> data;
        for (size_t i = 0; i + 1 < hex.size(); i += 2) data.push_back((BYTE)std::stoi(hex.substr(i, 2), nullptr, 16));
        // libvmx has a plain decoder and an AVX2 one for some widths. In 10 bits
        // they round differently, so FreeMix can only match one of them.
        std::vector<BYTE> plain, fast;
        for (int way = 0; way < 2; way++) {
            VMX_INSTANCE* v = VMX_Create({w, h}, VMX_PROFILE_OMT_SQ, VMX_COLORSPACE_BT709);
            if (way == 0) v->avx2 = 0;
            std::vector<BYTE> out((size_t)w * h * (deep ? 6 : 3));
            VMX_LoadFrom(v, data.data(), (int)data.size());
            if (deep) VMX_DecodePA16(v, out.data(), w * 2); else VMX_DecodeUYVA(v, out.data(), w * 2);
            VMX_Destroy(v);
            (way == 0 ? plain : fast) = out;
        }
        size_t apart = 0; int most = 0;
        for (size_t i = 0; i < plain.size(); i += deep ? 2 : 1) {
            int a = deep ? (plain[i] | plain[i + 1] << 8) >> 6 : plain[i], b = deep ? (fast[i] | fast[i + 1] << 8) >> 6 : fast[i];
            if (a != b) { apart++; most = std::max(most, std::abs(a - b)); }
        }
        if (apart) std::cout << "  libvmx against itself: " << w << "x" << h << " deep " << deep << " fields " << fields << ": " << apart << " of "
            << plain.size() / (deep ? 2 : 1) << " samples, by " << most << " at most\n";
        unsigned long long got = 14695981039346656037ULL;
        for (BYTE b : plain) { got ^= b; got *= 1099511628211ULL; }
        if (got == want) same++; else { wrong++; std::cout << "  differs: " << w << "x" << h << " deep " << deep << " fields " << fields << " size " << data.size() << "\n"; }
    }
    std::cout << "  same " << same << " different " << wrong << "\n";
    return wrong == 0 && same > 0 ? 0 : 1;
}
