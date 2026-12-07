import { createNodeService, nodeConfig } from './server';

process.umask(0o077);
const service = await createNodeService(nodeConfig(process.env));
const shutdown = () => {
  void service.close().then(() => { process.exitCode = 0; }, () => {
    console.error('gleanit-api graceful shutdown failed');
    process.exitCode = 1;
  });
};
process.once('SIGTERM', shutdown);
process.once('SIGINT', shutdown);
console.log(`gleanit-api listening ${service.origin}`);
