const input = require('node:readline').createInterface({input:process.stdin});
const send = message => console.log(JSON.stringify({jsonrpc:'2.0', ...message}));
const pending = [];
input.on('line', line => {
  const msg = JSON.parse(line);
  switch (msg.method) {
    case 'tenon.initialize':
      send({id:msg.id, result:{}});
      send({id:1, method:'tenon.ready', params:{}});
      break;
    case 'tenon.invoke':
      pending.push(msg);
      if (pending.length === 8) {
        for (const r of pending.reverse()) send({id:r.id, result:2*r.params.arguments.n});
        pending.length = 0;
      }
      break;
    case 'tenon.shutdown':
      send({id:msg.id, result:{}});
      input.close();
      process.stdin.pause();
  }
});
