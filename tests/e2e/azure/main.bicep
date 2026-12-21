// main.bicep
// Provision two RDMA-capable Azure VMs in the same VNet/subnet for RDMA testing.
//
// Azure Boost Guest RDMA uses each VM's Ethernet NIC. Enable both Guest RDMA
// and Accelerated Networking on that NIC, not a separate RDMA interface.
// Supported sizes and guest requirements: https://learn.microsoft.com/azure/virtual-network/guest-rdma
//
// Set AZURE_LOCATION, then run just azure-group, just azure-validate, just azure-deploy.

@description('Location for all resources. Use a region that offers the chosen RDMA VM size.')
@minLength(1)
param location string

@description('Prefix used for naming all resources.')
param namePrefix string = 'rdma'

// Small Guest RDMA candidates (check availability in your region):
//   'Standard_F1als_v7'   (1 vCPU, 2 GiB)
//   'Standard_F1alds_v7'  (1 vCPU, 2 GiB, local temp disk)
//   'Standard_D2ls_v6'    (2 vCPUs, 4 GiB)
//   'Standard_D2als_v7'   (2 vCPUs, 4 GiB)
@description('Guest RDMA VM sizes. Use different families to draw from separate vCPU quotas if needed.')
@minLength(2)
@maxLength(2)
param vmSizes array = [
  'Standard_F1als_v7'
  'Standard_F1als_v7'
]

@description('Admin username for the VMs.')
param adminUsername string = 'azureuser'

@description('SSH public key for the admin user (contents of e.g. ~/.ssh/id_ed25519.pub).')
@secure()
param adminPublicKey string

@description('Address space for the virtual network.')
param vnetAddressPrefix string = '10.0.0.0/16'

@description('Address prefix for the subnet hosting the VMs.')
param subnetAddressPrefix string = '10.0.1.0/24'

@description('Ubuntu Server 26.04 LTS image reference.')
param imageReference object = {
  publisher: 'Canonical'
  offer: 'ubuntu-26_04-lts'
  sku: 'server'
  version: 'latest'
}

// Two VMs are provisioned for RDMA point-to-point testing.
var vmCount = 2

var nsgName = '${namePrefix}-nsg'
var vnetName = '${namePrefix}-vnet'
var subnetName = '${namePrefix}-subnet'

resource nsg 'Microsoft.Network/networkSecurityGroups@2024-05-01' = {
  name: nsgName
  location: location
  properties: {
    securityRules: [
      {
        name: 'AllowSSHInbound'
        properties: {
          priority: 1000
          direction: 'Inbound'
          access: 'Allow'
          protocol: 'Tcp'
          sourcePortRange: '*'
          destinationPortRange: '22'
          sourceAddressPrefix: '*'
          destinationAddressPrefix: '*'
        }
      }
      {
        // Allow all traffic between VMs within the subnet (RDMA test traffic).
        name: 'AllowIntraSubnet'
        properties: {
          priority: 1100
          direction: 'Inbound'
          access: 'Allow'
          protocol: '*'
          sourcePortRange: '*'
          destinationPortRange: '*'
          sourceAddressPrefix: subnetAddressPrefix
          destinationAddressPrefix: subnetAddressPrefix
        }
      }
    ]
  }
}

resource vnet 'Microsoft.Network/virtualNetworks@2024-05-01' = {
  name: vnetName
  location: location
  properties: {
    addressSpace: {
      addressPrefixes: [
        vnetAddressPrefix
      ]
    }
    subnets: [
      {
        name: subnetName
        properties: {
          addressPrefix: subnetAddressPrefix
          networkSecurityGroup: {
            id: nsg.id
          }
        }
      }
    ]
  }
}

resource publicIps 'Microsoft.Network/publicIPAddresses@2024-05-01' = [for i in range(0, vmCount): {
  name: '${namePrefix}-pip-${i}'
  location: location
  sku: {
    name: 'Standard'
  }
  properties: {
    publicIPAllocationMethod: 'Static'
  }
}]

resource nics 'Microsoft.Network/networkInterfaces@2026-07-01' = [for i in range(0, vmCount): {
  name: '${namePrefix}-nic-${i}'
  location: location
  properties: {
    enableAcceleratedNetworking: true
    enableGuestRdma: true
    ipConfigurations: [
      {
        name: 'ipconfig1'
        properties: {
          subnet: {
            id: '${vnet.id}/subnets/${subnetName}'
          }
          privateIPAllocationMethod: 'Dynamic'
          publicIPAddress: {
            id: publicIps[i].id
          }
        }
      }
    ]
  }
}]

resource vms 'Microsoft.Compute/virtualMachines@2024-07-01' = [for i in range(0, vmCount): {
  name: '${namePrefix}-vm-${i}'
  location: location
  properties: {
    hardwareProfile: {
      vmSize: vmSizes[i]
    }
    osProfile: {
      computerName: '${namePrefix}-vm-${i}'
      adminUsername: adminUsername
      linuxConfiguration: {
        disablePasswordAuthentication: true
        ssh: {
          publicKeys: [
            {
              path: '/home/${adminUsername}/.ssh/authorized_keys'
              keyData: adminPublicKey
            }
          ]
        }
      }
    }
    storageProfile: {
      imageReference: imageReference
      osDisk: {
        createOption: 'FromImage'
        managedDisk: {
          storageAccountType: 'Premium_LRS'
        }
      }
    }
    networkProfile: {
      networkInterfaces: [
        {
          id: nics[i].id
        }
      ]
    }
  }
}]

output vmNames array = [for i in range(0, vmCount): vms[i].name]
output privateIps array = [for i in range(0, vmCount): nics[i].properties.ipConfigurations[0].properties.privateIPAddress]
output publicIps array = [for i in range(0, vmCount): publicIps[i].properties.ipAddress]
output adminUsername string = adminUsername
