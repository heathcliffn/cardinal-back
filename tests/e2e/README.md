# End-to-end test

Runs the real binary against MySQL 8.4 in Docker and fake Supabase, Coolify and GitHub APIs (`mock.py`).

```bash
docker run -d --name cmysql -e MYSQL_ROOT_PASSWORD=root -p 3306:3306 mysql:8.4
docker exec -i cmysql mysql -uroot -proot < deploy/cardinal.sql      # after ~20 s
mkdir -p /tmp/cardinal-e2e && openssl genrsa -out /tmp/cardinal-e2e/gh.pem 2048
python3 tests/e2e/mock.py &
. tests/e2e/env.sh && cargo run --release &
python3 -m venv /tmp/cardinal-e2e/venv && /tmp/cardinal-e2e/venv/bin/pip install websocket-client pyjwt requests
/tmp/cardinal-e2e/venv/bin/python tests/e2e/e2e.py
```
