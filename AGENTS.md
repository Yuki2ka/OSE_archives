## End of message = build

After fixing errors or changing multiple source, at the end of your answer run the project's build script if available e.g.:

build.*py

always prefer available build files, prefer console build if available. do not hallucinate about 'toolchains': all available and working. do not build GPUI, do not build CUDA - it is big and slow. EGUI - build only if really necessary to ensure difficult cases.