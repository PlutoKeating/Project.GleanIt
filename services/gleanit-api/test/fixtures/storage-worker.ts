import { storageContract } from '../helpers/storage-contract';
import { expireDiscovery } from '../../src/discovery';
export class StorageProbe {
  constructor(private readonly state: DurableObjectState) {}
  fetch() {
    return this.state.blockConcurrencyWhile(async () => Response.json(await storageContract(this.state.storage)));
  }
  alarm() { return this.state.blockConcurrencyWhile(() => expireDiscovery(this.state.storage)); }
}
export default {
  fetch(request: Request, env: { PROBE: DurableObjectNamespace }) {
    return env.PROBE.get(env.PROBE.idFromName('synthetic-contract')).fetch(request);
  },
};
