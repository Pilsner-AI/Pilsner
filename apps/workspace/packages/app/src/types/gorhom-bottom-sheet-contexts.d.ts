// The package ships the compiled context at runtime but omits its declaration from the module
// build. Re-export the published TypeScript contract for the private provider bridge.
declare module "@gorhom/bottom-sheet/lib/commonjs/contexts/index.js" {
  export { BottomSheetModalInternalProvider } from "@gorhom/bottom-sheet/lib/typescript/contexts";
}
