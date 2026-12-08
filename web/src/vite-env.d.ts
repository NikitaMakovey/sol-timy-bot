/// <reference types="vite/client" />

interface ImportMetaEnv {
  readonly VITE_API_BASE_URL?: string;
  readonly VITE_RPC_URL?: string;
  readonly VITE_PHANTOM_APP_ID?: string;
  /** timy_escrow program id override (defaults to the contract id) */
  readonly VITE_ESCROW_PROGRAM_ID?: string;
}
