-- Run once on the MySQL server as root.
CREATE DATABASE IF NOT EXISTS cardinal CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE USER IF NOT EXISTS 'cardinal'@'%' IDENTIFIED BY 'CHANGE_ME';
GRANT ALL PRIVILEGES ON cardinal.* TO 'cardinal'@'%';

-- Creates and drops only databases named u_..., plus their accounts.
-- Creates users' databases and accounts (u_xxxxxxxxxxxx). Restrict the host to the edge VM's address.
CREATE USER IF NOT EXISTS 'cardinal_provisioner'@'%' IDENTIFIED BY 'CHANGE_ME';
GRANT CREATE USER ON *.* TO 'cardinal_provisioner'@'%';
GRANT ALL PRIVILEGES ON `u\_%`.* TO 'cardinal_provisioner'@'%' WITH GRANT OPTION;
FLUSH PRIVILEGES;
